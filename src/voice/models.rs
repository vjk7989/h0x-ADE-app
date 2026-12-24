//! The speech models offered (VADR-8), each pinned to one revision and checksum.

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
}

/// In the order they are listed.
pub static MODELS: [Model; 5] = [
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
    use super::MODELS;

    #[test]
    fn every_model_is_pinned_to_a_revision_and_a_checksum() {
        let ids: Vec<_> = MODELS.iter().map(|m| m.id).collect();
        assert_eq!(ids, ["moonshine-streaming-tiny", "moonshine-streaming-small", "moonshine-streaming-medium", "whisper-base", "parakeet-tdt-0.6b-v3"]);
        for m in &MODELS {
            let hex = |s: &str| s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            assert!(m.sha256.len() == 64 && hex(m.sha256), "{}", m.id);
            let rest = m.url.strip_prefix("https://huggingface.co/handy-computer/").unwrap();
            let revision = rest.split('/').nth(2).unwrap();
            assert!(revision.len() == 40 && hex(revision), "{}", m.id);
            assert_eq!(m.file(), format!("{}-Q8_0.gguf", m.id));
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
}
