//! The TinyASR models: one file per group of languages. tinylid, which comes
//! with the helper, says which of them is spoken.

use std::fs::File;
use std::io::Read;

use flate2::read::GzDecoder;
use tinyasr::{DEFAULT_BEAM, Files, Models, Transcription, lid};
use transcribe_cpp::CancelToken;

const VAD: &[u8] = include_bytes!("../assets/silero_vad.onnx.gz");
const LID: &[u8] = include_bytes!("../assets/tinylid.bin.gz");
/// The most a file may unpack to.
const LIMIT: u64 = 200_000_000;
/// Audio shorter than this (2 s) says too little about its language.
const SHORT: usize = 32000;

/// Whether the model file of this name is one of TinyASR's.
pub fn is_model(name: &str) -> bool {
    name.ends_with(".tzf.gz")
}

pub struct Tiny {
    models: Models,
    lid: lid::Model,
    /// The language found last.
    lang: Option<String>,
}

fn unpack(packed: impl Read) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    GzDecoder::new(packed)
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err("it unpacks to more than 200 MB".into());
    }
    Ok(bytes)
}

impl Tiny {
    pub fn load(path: &str, threads: usize) -> Result<Tiny, String> {
        let asr = unpack(File::open(path).map_err(|e| e.to_string())?)?;
        let vad = unpack(VAD)?;
        let mut models = Models::load(Files {
            asr: &asr,
            vad: &vad,
        })?;
        models.set_threads(threads);
        let mut lid = lid::Model::from_bytes(&unpack(LID)?)?;
        lid.set_vad(&vad)?;
        lid.set_threads(threads);
        Ok(Tiny {
            models,
            lid,
            lang: None,
        })
    }

    /// Empty when no speech is found, or the run is cancelled.
    pub fn transcribe(&mut self, samples: &[f32], cancel: &CancelToken) -> Result<String, String> {
        let lang = match &self.lang {
            Some(lang) if samples.len() < SHORT => lang.clone(),
            _ => match self.lid.detect(samples, &self.models.langs()) {
                Some((lang, _)) => self.lang.insert(lang).clone(),
                None => return Ok(String::new()),
            },
        };
        let mut run = Transcription::new(&self.models, &lang, DEFAULT_BEAM)?;
        run.push(samples);
        run.finish();
        let mut text = String::new();
        // Each step decodes one piece.
        loop {
            if cancel.is_cancelled() {
                return Ok(String::new());
            }
            let Some(piece) = run.next() else {
                return Ok(text);
            };
            for word in piece {
                if !word.join && !text.is_empty() {
                    text.push(' ');
                }
                text.push_str(&word.text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use flate2::{Compress, Compression, Crc, FlushCompress};

    use super::*;

    #[test]
    fn a_file_may_unpack_to_the_limit_and_an_endless_one_is_given_up() {
        const HEAD: [u8; 10] = [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
        // A million zeros packed so that they can be repeated.
        let zeros = vec![0; 1_000_000];
        let mut million = Vec::with_capacity(100_000);
        let mut packer = Compress::new(Compression::fast(), false);
        packer
            .compress_vec(&zeros, &mut million, FlushCompress::Full)
            .unwrap();
        assert_eq!(packer.total_in(), 1_000_000);

        let mut crc = Crc::new();
        let mut whole = HEAD.to_vec();
        for _ in 0..200 {
            crc.update(&zeros);
            whole.extend(&million);
        }
        whole.extend([1, 0, 0, 0xff, 0xff]);
        whole.extend(crc.sum().to_le_bytes());
        whole.extend(crc.amount().to_le_bytes());
        assert_eq!(unpack(&whole[..]).unwrap().len(), 200_000_000);

        struct Endless(Vec<u8>, usize);
        impl Read for Endless {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                let n = (&self.0[self.1..]).read(out)?;
                self.1 = (self.1 + n) % self.0.len();
                Ok(n)
            }
        }
        assert_eq!(
            unpack(HEAD.chain(Endless(million, 0))),
            Err("it unpacks to more than 200 MB".into())
        );
    }

    #[test]
    fn the_files_that_come_with_the_helper_load_and_hear_no_language_in_silence() {
        let mut lid = lid::Model::from_bytes(&unpack(LID).unwrap()).unwrap();
        lid.set_vad(&unpack(VAD).unwrap()).unwrap();
        // Those of the models offered.
        let langs = [
            "en", "es", "it", "pt", "hi", "mr", "ur", "ta", "te", "kn", "ml",
        ];
        for lang in langs {
            assert!(lid.languages().iter().any(|l| l == lang), "{lang}");
        }
        for samples in [0, 1, 511, 512, SHORT - 1, SHORT] {
            assert_eq!(lid.detect(&vec![0.0; samples], &langs), None, "{samples}");
        }
    }

    /// A file named by an environment variable.
    fn given(name: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
    }

    /// The samples of a 16 kHz mono WAV file with a plain header.
    fn sound(path: &str) -> Vec<f32> {
        let bytes = std::fs::read(path).unwrap();
        let at = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
        let samples = bytes[at..].chunks_exact(2);
        samples
            .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0)
            .collect()
    }

    #[test]
    #[ignore = "needs H0X_VOICE_TEST_TINY (en-es-it-pt.tzf.gz) and H0X_VOICE_TEST_WAV (jfk.wav)"]
    fn short_audio_keeps_the_language_and_two_seconds_find_it_anew() {
        let mut tiny = Tiny::load(&given("H0X_VOICE_TEST_TINY"), 4).unwrap();
        let jfk = sound(&given("H0X_VOICE_TEST_WAV"));
        let go = CancelToken::new();

        // No speech: no text, no error, and no language yet.
        for samples in [0, 1, SHORT - 1, SHORT, 3 * SHORT] {
            let text = tiny.transcribe(&vec![0.0; samples], &go);
            assert_eq!(text, Ok(String::new()), "{samples}");
            assert_eq!(tiny.lang, None, "{samples}");
        }
        // Short, but nothing was found before.
        let text = tiny.transcribe(&jfk[..SHORT - 1], &go).unwrap();
        assert!(!text.is_empty());
        assert_eq!(tiny.lang.as_deref(), Some("en"));

        tiny.lang = Some("es".into());
        tiny.transcribe(&jfk[..SHORT - 1], &go).unwrap();
        assert_eq!(tiny.lang.as_deref(), Some("es"), "just under 2 s");
        // Silence does not change it either, and still has no words.
        for samples in [0, 1, SHORT - 1, SHORT] {
            let text = tiny.transcribe(&vec![0.0; samples], &go);
            assert_eq!(text, Ok(String::new()), "{samples}");
            assert_eq!(tiny.lang.as_deref(), Some("es"), "{samples}");
        }
        tiny.transcribe(&jfk[..SHORT], &go).unwrap();
        assert_eq!(tiny.lang.as_deref(), Some("en"), "2 s");

        let text = tiny.transcribe(&jfk, &go).unwrap().to_lowercase();
        assert!(text.contains("what your country can do for you"), "{text}");
        assert!(!text.contains("  ") && text.trim() == text, "{text:?}");
    }

    #[test]
    #[ignore = "needs H0X_VOICE_TEST_TINY (en-es-it-pt.tzf.gz) and H0X_VOICE_TEST_WAV (jfk.wav)"]
    fn a_cancelled_run_has_no_text_and_the_next_one_has_it_all() {
        let mut tiny = Tiny::load(&given("H0X_VOICE_TEST_TINY"), 4).unwrap();
        let jfk = sound(&given("H0X_VOICE_TEST_WAV"));
        let whole = tiny.transcribe(&jfk, &CancelToken::new()).unwrap();
        assert!(!whole.is_empty());
        let stop = CancelToken::new();
        stop.cancel();
        assert_eq!(tiny.transcribe(&jfk, &stop), Ok(String::new()));
        assert_eq!(tiny.transcribe(&jfk, &CancelToken::new()), Ok(whole));
    }

    #[test]
    #[ignore = "needs H0X_VOICE_TEST_TINY_HI (hi-mr-ur.tzf.gz), H0X_VOICE_TEST_WAV_HI (Hindi) and H0X_VOICE_TEST_WAV (jfk.wav)"]
    fn the_language_is_one_of_the_models_own() {
        let mut tiny = Tiny::load(&given("H0X_VOICE_TEST_TINY_HI"), 4).unwrap();
        let go = CancelToken::new();
        // English, which this model does not have.
        tiny.transcribe(&sound(&given("H0X_VOICE_TEST_WAV")), &go)
            .unwrap();
        let found = tiny.lang.clone().unwrap();
        assert!(["hi", "mr", "ur"].contains(&found.as_str()), "{found}");

        tiny.lang = Some("ur".into());
        let text = tiny.transcribe(&sound(&given("H0X_VOICE_TEST_WAV_HI")), &go);
        assert_eq!(tiny.lang.as_deref(), Some("hi"));
        let text = text.unwrap();
        let devanagari = |c| ('\u{900}'..='\u{97f}').contains(&c);
        assert!(text.chars().any(devanagari), "{text:?}");
    }
}
