//! Cuts a stream of 16 kHz mono audio into phrases at the pauses.

use std::collections::VecDeque;

/// 0.1 s.
const FRAME: usize = 1600;
/// Frames the quiet level is taken from (10 s).
const HISTORY: usize = 100;
/// Quiet frames that end a phrase with sound (1.2 s): at less, a pause to think broke sentences.
pub(crate) const PAUSE: usize = 12;
/// A phrase is cut here even without a pause (10 s): runs stay under a second.
const LONGEST: usize = 100;
/// Where to look for the quietest frame at that cut (last 5 s).
const SEARCH: usize = 50;
/// Quiet frames kept before the first sound.
const LEAD: usize = 3;
/// One loud frame is a click or a knock, not a word.
const SOUND: usize = 2;
/// Anything shorter is dropped (0.5 s): the engine makes up a word for a scrap of sound.
const SCRAP: usize = FRAME * 5;

/// How many of these frames are not quiet.
fn loud(frames: &[(f32, bool)]) -> usize {
    frames.iter().filter(|f| f.1).count()
}

pub fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|x| x * x).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

#[derive(Default)]
pub struct Phrases {
    /// The open phrase, then less than one frame not looked at yet.
    audio: Vec<f32>,
    /// Level of each frame of the open phrase, and whether it is not quiet.
    frames: Vec<(f32, bool)>,
    history: VecDeque<f32>,
    quiet: usize,
    /// Frames with sound so far, over all phrases.
    sounds: usize,
    /// Hear very quiet speech too. Only for a model that writes nothing for faint noise:
    /// the others make up words from it.
    pub faint: bool,
}

impl Phrases {
    /// Takes any number of samples, gives back the phrases they finished.
    pub fn push(&mut self, samples: &[f32]) -> Vec<Vec<f32>> {
        let mut done = Vec::new();
        for part in samples.chunks(FRAME) {
            self.audio.extend_from_slice(part);
            while self.audio.len() >= (self.frames.len() + 1) * FRAME {
                self.frame();
                let len = self.frames.len();
                if self.quiet >= PAUSE && self.sound() {
                    done.extend(self.cut(len - 2));
                } else if len >= LONGEST {
                    let level = |i: &usize| self.frames[*i].0;
                    let at = (len - SEARCH..len).min_by(|a, b| level(a).total_cmp(&level(b)));
                    done.extend(self.cut(at.unwrap_or(len)));
                }
            }
        }
        done
    }

    /// The phrase being spoken, once it has any sound: a live run needs a second of it, which
    /// a lone click never gets, and a forced cut can leave one loud frame of ongoing speech.
    pub fn open(&self) -> Option<&[f32]> {
        (loud(&self.frames) > 0).then(|| &self.audio[..self.frames.len() * FRAME])
    }

    /// What is left when the recording ends.
    pub fn finish(self) -> Option<Vec<f32>> {
        let tail = &self.audio[self.frames.len() * FRAME..];
        let tail_loud = !tail.is_empty() && rms(tail) >= self.quiet_level(rms(tail));
        let enough = loud(&self.frames) + usize::from(tail_loud) >= SOUND;
        (enough && self.audio.len() >= SCRAP).then_some(self.audio)
    }

    /// Whether the last 0.2 s were quiet.
    pub fn ends_quiet(&self) -> bool {
        // And what follows the last whole frame, once it is long enough (10 ms) to judge.
        let rest = &self.audio[self.frames.len() * FRAME..];
        let rest_loud = rest.len() >= FRAME / 10 && rms(rest) >= self.quiet_level(rms(rest));
        self.quiet >= 2 && !rest_loud
    }

    fn sound(&self) -> bool {
        loud(&self.frames) >= SOUND
    }

    /// Goes up with every frame that has sound.
    pub fn sounds(&self) -> usize {
        self.sounds
    }

    /// Samples of the open phrase from its first sound on.
    pub fn sounding(&self) -> usize {
        let first = self.frames.iter().position(|f| f.1);
        first.map_or(0, |at| (self.frames.len() - at) * FRAME)
    }

    /// Samples of the open phrase up to its last sound.
    pub fn sound_end(&self) -> usize {
        let last = self.frames.iter().rposition(|f| f.1);
        last.map_or(0, |at| (at + 1) * FRAME)
    }

    /// Whether the open phrase would be kept if it ended here, and its last
    /// 0.2 s were quiet.
    pub fn paused(&self) -> bool {
        self.sound() && self.frames.len() * FRAME >= SCRAP && self.quiet >= 2
    }

    /// Three times the lowest level of the last 10 s, within bounds.
    fn quiet_level(&self, newest: f32) -> f32 {
        let lowest = self.history.iter().copied().fold(newest, f32::min);
        let least = if self.faint { 0.0007 } else { 0.002 };
        (lowest * 3.0).clamp(least, 0.03)
    }

    fn frame(&mut self) {
        let start = self.frames.len() * FRAME;
        let level = rms(&self.audio[start..start + FRAME]);
        let loud = level >= self.quiet_level(level);
        self.history.push_back(level);
        if self.history.len() > HISTORY {
            self.history.pop_front();
        }
        self.quiet = if loud { 0 } else { self.quiet + 1 };
        self.sounds += usize::from(loud);
        self.frames.push((level, loud));
        if !self.sound() {
            // At most LEAD quiet frames stay before the first sound, and a lone click goes
            // once that much quiet has followed it.
            let len = self.frames.len();
            let before = self.frames.iter().position(|f| f.1).unwrap_or(len);
            let extra = if self.quiet > LEAD {
                len.saturating_sub(LEAD)
            } else {
                usize::from(before > LEAD)
            };
            self.frames.drain(..extra);
            self.audio.drain(..extra * FRAME);
        }
    }

    /// Ends the phrase before frame `at`; a phrase without sound is dropped.
    fn cut(&mut self, at: usize) -> Option<Vec<f32>> {
        let rest = self.audio.split_off(at * FRAME);
        let phrase = std::mem::replace(&mut self.audio, rest);
        let kept = loud(&self.frames[..at]) >= SOUND;
        self.frames.drain(..at);
        self.quiet = self.quiet.min(self.frames.len());
        kept.then_some(phrase)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frames: usize) -> Vec<f32> {
        vec![0.1; frames * FRAME]
    }

    fn silence(frames: usize) -> Vec<f32> {
        vec![0.0; frames * FRAME]
    }

    #[test]
    fn cuts_at_a_pause() {
        let mut p = Phrases::default();
        assert!(p.push(&tone(35)).is_empty());
        let done = p.push(&silence(PAUSE));
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].len(), (35 + PAUSE - 2) * FRAME);
        assert_eq!(p.open(), None);
        assert_eq!(p.finish(), None);
    }

    #[test]
    fn keeps_little_silence_before_the_first_sound() {
        let mut p = Phrases::default();
        for chunk in silence(100).chunks(123) {
            assert!(p.push(chunk).is_empty());
        }
        p.push(&tone(3));
        assert!(p.finish().unwrap().len() <= (LEAD + 4) * FRAME);
    }

    /// `loud` frames of sound then `quiet` near-silent ones, over and over; no two samples are equal.
    fn speech(pattern: &[(usize, usize)]) -> Vec<f32> {
        let mut out = Vec::new();
        for &(loud, quiet) in pattern {
            for i in 0..(loud + quiet) * FRAME {
                let n = out.len() as f32;
                let is_loud = i < loud * FRAME;
                out.push(if is_loud { 0.1 + n * 1e-7 } else { n * 1e-9 });
            }
        }
        out
    }

    #[test]
    fn any_chunk_size_gives_the_same_phrases_and_loses_nothing() {
        // Pauses too short, just long enough and one more, and a stretch that needs forced cuts.
        let mut sound = speech(&[
            (35, PAUSE),
            (10, PAUSE - 1),
            (20, PAUSE + 1),
            (230, PAUSE),
            (12, 0),
        ]);
        sound.extend([0.2; 777]);
        let run = |size: usize| {
            let mut p = Phrases::default();
            let mut all: Vec<Vec<f32>> = sound.chunks(size).flat_map(|c| p.push(c)).collect();
            all.extend(p.finish());
            all
        };
        let whole = run(sound.len());
        assert!(whole.len() >= 5, "{}", whole.len());
        assert!(whole.concat() == sound, "audio was lost or doubled");
        for size in [1, 7, FRAME - 1, FRAME, FRAME + 1, 48000] {
            assert!(run(size) == whole, "chunks of {size}");
        }
    }

    #[test]
    fn a_pause_ends_a_phrase_of_any_length_and_not_a_frame_sooner() {
        for sound in [SOUND, 5, 35] {
            let mut p = Phrases::default();
            p.push(&tone(sound));
            assert!(
                p.push(&silence(PAUSE)[1..]).is_empty(),
                "{sound}: pause too short"
            );
            let done = p.push(&[0.0]);
            assert_eq!(done.len(), 1, "{sound}");
            assert_eq!(done[0].len(), (sound + PAUSE - 2) * FRAME);
            assert_eq!(p.open(), None);
            // Nothing more comes of the quiet after it.
            assert!(p.push(&silence(100)).is_empty());
            assert_eq!(p.finish(), None);
        }
    }

    #[test]
    fn ten_seconds_without_a_pause_cut_at_the_quietest_of_the_last_five() {
        // A dip before the last five seconds does not count, however deep.
        for dip in [LONGEST - SEARCH, 73, LONGEST - 1] {
            let mut sound = tone(LONGEST);
            sound[40 * FRAME..41 * FRAME].fill(0.04);
            sound[dip * FRAME..(dip + 1) * FRAME].fill(0.05);
            let mut p = Phrases::default();
            assert!(p.push(&sound[1..]).is_empty());
            let done = p.push(&[0.1]);
            assert_eq!(done.len(), 1);
            assert_eq!(done[0].len(), dip * FRAME);
            assert_eq!(p.open().unwrap().len(), (LONGEST - dip) * FRAME);
        }
    }

    #[test]
    fn it_ends_quiet_from_two_tenths_of_a_second_on_whatever_the_chunks() {
        for size in [1, 7, FRAME - 1, FRAME, FRAME + 1, 48000] {
            let mut p = Phrases::default();
            assert!(!p.ends_quiet());
            tone(3).chunks(size).for_each(|c| drop(p.push(c)));
            assert!(!p.ends_quiet(), "{size}");
            silence(2)[1..].chunks(size).for_each(|c| drop(p.push(c)));
            assert!(!p.ends_quiet(), "{size}");
            p.push(&[]);
            assert!(!p.ends_quiet(), "{size}");
            p.push(&[0.0]);
            p.push(&[]);
            assert!(p.ends_quiet(), "{size}");
            // Speech again.
            p.push(&tone(1));
            assert!(!p.ends_quiet(), "{size}");
        }
        // Also over the cut of a phrase at a pause, and long after it.
        let mut p = Phrases::default();
        p.push(&tone(30));
        for frame in 1..=3 * HISTORY {
            p.push(&silence(1));
            assert_eq!(p.ends_quiet(), frame >= 2, "{frame}");
        }
    }

    // The microphone closes at a stop when it ends quiet: the word would be cut off.
    #[test]
    fn a_word_begun_less_than_a_tenth_of_a_second_ago_does_not_end_quiet() {
        let mut p = Phrases::default();
        p.push(&tone(5));
        p.push(&silence(3));
        assert!(p.ends_quiet());
        p.push(&tone(1)[1..]);
        assert!(!p.ends_quiet());
    }

    #[test]
    fn two_tenths_of_a_second_of_quiet_are_a_pause() {
        let mut p = Phrases::default();
        p.push(&tone(5));
        assert!(!p.paused());
        p.push(&silence(1));
        assert!(!p.paused());
        p.push(&silence(1)[1..]);
        assert!(!p.paused());
        p.push(&[0.0]);
        assert!(p.paused());
    }

    #[test]
    fn half_a_second_is_the_shortest_leftover_kept() {
        for (len, kept) in [(0, false), (1, false), (SCRAP - 1, false), (SCRAP, true)] {
            let mut p = Phrases::default();
            assert!(p.push(&vec![0.1; len]).is_empty());
            assert_eq!(p.finish().map(|a| a.len()), kept.then_some(len), "{len}");
        }
    }

    #[test]
    fn a_click_in_a_silent_room_is_not_a_phrase() {
        // VADR-11: a single very short sound is ignored.
        let mut p = Phrases::default();
        p.push(&silence(10));
        p.push(&tone(1));
        let done = p.push(&silence(50));
        let lengths: Vec<_> = done.iter().map(|d| d.len() as f32 / 16000.0).collect();
        assert!(
            done.is_empty(),
            "a 0.1 s click gave phrases of {lengths:?} s"
        );
        assert_eq!(p.finish(), None);
    }

    #[test]
    fn a_sound_in_a_pause_starts_the_pause_over_and_stays_in_the_phrase() {
        // A knock, and a short word after a pause to think, just before the pause was long enough.
        for sound in [1, SOUND] {
            let mut p = Phrases::default();
            p.push(&tone(20));
            assert!(p.push(&silence(PAUSE - 1)).is_empty(), "{sound}");
            p.push(&tone(sound));
            assert!(p.push(&silence(PAUSE - 1)).is_empty(), "{sound}");
            let done = p.push(&silence(1));
            assert_eq!(done.len(), 1, "{sound}");
            assert_eq!(done[0].len(), (20 + PAUSE - 1 + sound + PAUSE - 2) * FRAME);
            assert_eq!(p.finish(), None);
        }
    }

    #[test]
    fn steady_noise_is_quiet_and_speech_over_it_is_not() {
        // Room level, then speech level: a silent room with a quiet speaker, and a loud fan.
        for (room, voice) in [(0.0005, 0.008), (0.005, 0.02), (0.02, 0.1)] {
            let mut p = Phrases::default();
            assert!(p.push(&vec![room; 600 * FRAME]).is_empty(), "{room}");
            assert_eq!(p.open(), None, "{room}");
            p.push(&vec![voice; 10 * FRAME]);
            assert!(p.open().is_some(), "{voice} over {room}");
            assert!(p.finish().is_some());
        }
    }

    #[test]
    fn very_quiet_speech_is_a_phrase_only_when_faint_speech_is_wanted() {
        // Voice level in a very quiet room, and the phrases it gives with `faint` off and on.
        for (voice, off, on) in [
            (0.00065, 0, 0),
            (0.00075, 0, 1),
            (0.0009, 0, 1),
            (0.0019, 0, 1),
            (0.0021, 1, 1),
        ] {
            for (faint, expected) in [(false, off), (true, on)] {
                let mut p = Phrases::default();
                p.faint = faint;
                assert!(p.push(&[0.00003; 20 * FRAME]).is_empty());
                assert!(p.push(&[voice; 10 * FRAME]).is_empty());
                let done = p.push(&[0.00003; PAUSE * FRAME]);
                assert_eq!(done.len(), expected, "{voice}, faint {faint}");
                assert_eq!(p.finish(), None, "{voice}, faint {faint}");
            }
        }
    }

    #[test]
    fn faint_steady_noise_is_never_a_phrase() {
        for room in [0.0002, 0.0005, 0.0007, 0.001, 0.0015] {
            for faint in [false, true] {
                let mut p = Phrases::default();
                p.faint = faint;
                for _ in 0..3 * HISTORY {
                    assert!(p.push(&[room; FRAME]).is_empty(), "{room}, faint {faint}");
                    assert_eq!(p.open(), None, "{room}, faint {faint}");
                }
                assert_eq!(p.finish(), None, "{room}, faint {faint}");
            }
        }
    }

    #[test]
    fn broken_samples_do_not_panic_or_deafen_it() {
        let broken = [f32::NAN, -f32::NAN, f32::INFINITY, f32::MAX, -40.0];
        for bad in broken {
            let mut p = Phrases::default();
            p.push(&vec![bad; 250 * FRAME + 5]);
            p.push(&silence(PAUSE + 1));
            p.push(&silence(HISTORY));
            assert_eq!(p.open(), None, "{bad}");
            p.push(&tone(10));
            assert!(p.finish().is_some(), "deaf after {bad}");
        }
        // One bad sample in good speech loses none of it.
        let mut sound = tone(35);
        sound[20 * FRAME] = f32::NAN;
        let mut p = Phrases::default();
        p.push(&sound);
        assert_eq!(p.finish().unwrap().len(), sound.len());
    }

    #[test]
    fn ten_minutes_keep_only_the_open_phrase() {
        for (level, most) in [(0.1, LONGEST), (0.005, LEAD), (0.0, LEAD)] {
            let mut p = Phrases::default();
            for _ in 0..600 {
                p.push(&vec![level; 16000]);
                assert!(p.audio.len() <= most * FRAME, "{level}: {}", p.audio.len());
                assert!(p.audio.capacity() <= 4 * LONGEST * FRAME);
                assert!(p.frames.len() <= most && p.history.len() <= HISTORY);
            }
        }
    }
}
