//! The speech models offered (VADR-8), each pinned to one revision and checksum.

/// Our public copy of every model on GitHub: the same files, byte for byte.
pub const BACKUP: &str = "https://github.com/hyper-0x/h0x-ADE-Models/releases/download/speech-2/";

pub struct Model {
    pub id: &'static str,
    pub name: &'static str,
    pub languages: &'static str,
    /// Bytes.
    pub size: u64,
    pub sha256: &'static str,
    pub licence: &'static str,
    /// The credit a CC-BY licence asks to be shown.
    pub attribution: Option<&'static str>,
    pub recommended: bool,
    pub url: &'static str,
}

impl Model {
    /// The name it is saved under: the last part of the URL.
    pub fn file(&self) -> &'static str {
        self.url.rsplit('/').next().unwrap_or(self.url)
    }

    /// Its address in the copy at `base` (`BACKUP`).
    pub fn copy_at(&self, base: &str) -> String {
        format!("{base}{}", self.file())
    }
}

/// In the order they are listed.
pub static MODELS: [Model; 9] = [
    Model {
        id: "moonshine-streaming-tiny",
        name: "Moonshine Tiny",
        languages: "English",
        size: 50_462_816,
        sha256: "930e4622ad3a24158b91406c30c977fa6a26b34cb32d6ac3e57cfb23383a869e",
        licence: "MIT",
        attribution: None,
        recommended: false,
        url: "https://huggingface.co/handy-computer/moonshine-streaming-tiny-gguf/resolve/85ddff612fa3a2cf40b2f745abcfa90ef82f293b/moonshine-streaming-tiny-Q8_0.gguf",
    },
    Model {
        id: "moonshine-streaming-small",
        name: "Moonshine Small",
        languages: "English",
        size: 198_506_848,
        sha256: "d03670f69629b649085d0f44a63d97668b4119117cc9611a4e4ad94341713dfc",
        licence: "MIT",
        attribution: None,
        recommended: true,
        url: "https://huggingface.co/handy-computer/moonshine-streaming-small-gguf/resolve/41444173ed8210852a883e046fadcfba3e7bfbae/moonshine-streaming-small-Q8_0.gguf",
    },
    Model {
        id: "moonshine-streaming-medium",
        name: "Moonshine Medium",
        languages: "English",
        size: 295_793_568,
        sha256: "f7c9564249b508f6012927ec4f9e536087da53a7047f858ca9975bea5f75299e",
        licence: "MIT",
        attribution: None,
        recommended: false,
        url: "https://huggingface.co/handy-computer/moonshine-streaming-medium-gguf/resolve/c722a9455a40a1844c3d25267dc84eff61d8dd84/moonshine-streaming-medium-Q8_0.gguf",
    },
    Model {
        id: "whisper-base",
        name: "Whisper Base",
        languages: "99 languages",
        size: 84_962_880,
        sha256: "81c069428bc8a24551a8169cf31cf09bcfd9d4cf50389ae281323c9aa9648c81",
        licence: "Apache-2.0",
        attribution: None,
        recommended: false,
        url: "https://huggingface.co/handy-computer/whisper-base-gguf/resolve/e0f69524f648720eca44c024d1d0dbb7027d1fa0/whisper-base-Q8_0.gguf",
    },
    Model {
        id: "tinyasr-en-es-it-pt",
        name: "TinyASR European",
        languages: "English, Spanish, Italian, Portuguese",
        size: 32_201_841,
        sha256: "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20",
        licence: "Apache-2.0",
        attribution: None,
        recommended: false,
        url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239/models/en-es-it-pt.tzf.gz",
    },
    Model {
        id: "tinyasr-hi-mr-ur",
        name: "TinyASR Hindi",
        languages: "Hindi, Marathi, Urdu",
        size: 31_845_582,
        sha256: "e3e961db0dfb0fc7508b70015280a1e7aae97d5a458840ca08b7d475e59a94ed",
        licence: "Apache-2.0",
        attribution: None,
        recommended: false,
        url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239/models/hi-mr-ur.tzf.gz",
    },
    Model {
        id: "tinyasr-ta-te-kn-ml",
        name: "TinyASR South Indian",
        languages: "Tamil, Telugu, Kannada, Malayalam",
        size: 38_749_394,
        sha256: "650a602c38c3472f0edc7aed79419fa059dc1b8887dc2e49e2333503add04853",
        licence: "Apache-2.0",
        attribution: None,
        recommended: false,
        url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239/models/ta-te-kn-ml.tzf.gz",
    },
    Model {
        id: "cohere-transcribe-2.0-nano",
        name: "Cohere Transcribe 2 Nano",
        languages: "14 languages",
        size: 527_797_280,
        sha256: "2afb16bce03e75f2c25aefc3dbc0eaba8734a98a6ddb3bba50147d6b6fcbcd89",
        licence: "Apache-2.0",
        attribution: None,
        recommended: false,
        url: "https://huggingface.co/handy-computer/cohere-transcribe-2.0-nano-gguf/resolve/e964315c3683c5c767418452ccce0819f455ac11/cohere-transcribe-2.0-nano-Q8_0.gguf",
    },
    Model {
        id: "parakeet-tdt-0.6b-v3",
        name: "Parakeet TDT 0.6B v3",
        languages: "25 languages",
        size: 739_508_576,
        sha256: "5859f77944efcd8eafa23a6350731960b2b55b2203df51f319665c807d802cc7",
        licence: "CC-BY-4.0",
        attribution: Some("Parakeet TDT 0.6B v3 by NVIDIA, CC BY 4.0"),
        recommended: false,
        url: "https://huggingface.co/handy-computer/parakeet-tdt-0.6b-v3-gguf/resolve/85ac09ea12fc4b1112fa76810059364bc6adc9de/parakeet-tdt-0.6b-v3-Q8_0.gguf",
    },
];

#[cfg(test)]
mod tests {
    use super::{BACKUP, MODELS, Model};

    #[test]
    fn every_model_is_pinned_to_a_revision_and_a_checksum() {
        let ids: Vec<_> = MODELS.iter().map(|m| m.id).collect();
        assert_eq!(ids, ["moonshine-streaming-tiny", "moonshine-streaming-small", "moonshine-streaming-medium", "whisper-base", "tinyasr-en-es-it-pt", "tinyasr-hi-mr-ur", "tinyasr-ta-te-kn-ml", "cohere-transcribe-2.0-nano", "parakeet-tdt-0.6b-v3"]);
        for m in &MODELS {
            let hex = |s: &str| s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            assert!(m.sha256.len() == 64 && hex(m.sha256), "{}", m.id);
            // TinyASR is Telegram's, one repository with a file per group of languages.
            let (repo, file) = match m.id.strip_prefix("tinyasr-") {
                Some(languages) => ("TelegramMessenger/TinyASR/".to_owned(), format!("models/{languages}.tzf.gz")),
                None => (format!("handy-computer/{}-gguf/", m.id), format!("{}-Q8_0.gguf", m.id)),
            };
            let rest = m.url.strip_prefix("https://huggingface.co/").and_then(|u| u.strip_prefix(&repo)).and_then(|u| u.strip_prefix("resolve/")).unwrap();
            let (revision, path) = rest.split_once('/').unwrap();
            assert!(revision.len() == 40 && hex(revision), "{}", m.id);
            assert_eq!(path, file);
            assert_eq!(m.attribution.is_some(), m.licence == "CC-BY-4.0", "{}", m.id);
        }
        assert_eq!(MODELS.iter().filter(|m| m.recommended).map(|m| m.id).collect::<Vec<_>>(), ["moonshine-streaming-small"]);
    }

    #[test]
    fn every_model_has_a_size_an_allowed_licence_and_its_credit() {
        for m in &MODELS {
            assert!(m.size > 1_000_000, "{}", m.id);
            assert!(["MIT", "Apache-2.0", "CC-BY-4.0"].contains(&m.licence), "{}: {}", m.id, m.licence);
            assert!(m.attribution.is_none_or(|credit| credit.contains(m.name) && credit.contains("CC BY 4.0")), "{}", m.id);
        }
        assert!(MODELS.iter().any(|m| m.languages != "English"), "one model is multilingual");
    }

    #[test]
    fn every_model_has_its_own_id_file_and_checksum_and_an_address_in_the_backup() {
        let distinct = |of: fn(&Model) -> &'static str| MODELS.iter().map(of).collect::<std::collections::BTreeSet<_>>().len();
        assert_eq!([distinct(|m| m.id), distinct(|m| m.file()), distinct(|m| m.sha256)], [9; 3]);
        for m in &MODELS {
            let file = match m.id.strip_prefix("tinyasr-") {
                Some(languages) => format!("{languages}.tzf.gz"),
                None => format!("{}-Q8_0.gguf", m.id),
            };
            let copy = format!("https://github.com/hyper-0x/h0x-ADE-Models/releases/download/speech-2/{file}");
            assert_eq!(m.copy_at(BACKUP), copy);
        }
    }
}
