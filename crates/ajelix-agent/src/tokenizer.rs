use serde::Serialize;
use tiktoken_rs::CoreBPE;

/// Standalone token counter. Construction never downloads vocabulary data.
pub struct Tokenizer {
    encoding: Option<CoreBPE>,
    encoding_name: String,
}

impl Tokenizer {
    pub fn o200k() -> Self {
        Self {
            encoding: tiktoken_rs::o200k_base().ok(),
            encoding_name: crate::defaults::tokenizer::DEFAULT_ENCODING.into(),
        }
    }

    /// Only o200k_base has SDK parity. Unknown names deliberately use fallback.
    pub fn new(encoding_name: impl Into<String>) -> Self {
        let name = encoding_name.into();
        if name.eq_ignore_ascii_case(crate::defaults::tokenizer::DEFAULT_ENCODING) {
            Self::o200k()
        } else {
            Self {
                encoding: None,
                encoding_name: name,
            }
        }
    }

    pub fn encoding_name(&self) -> &str {
        &self.encoding_name
    }
    pub fn is_exact(&self) -> bool {
        self.encoding.is_some()
    }

    pub fn count(&self, text: &str) -> usize {
        match &self.encoding {
            Some(encoding) => encoding.encode_ordinary(text).len(),
            None => text
                .chars()
                .count()
                .div_ceil(crate::defaults::tokenizer::FALLBACK_CHARS_PER_TOKEN),
        }
    }

    /// Exact accounting operates on the same serialized messages sent to the
    /// provider, rather than summing user-visible text lengths.
    pub fn count_messages(&self, messages: &[crate::AgentMessage]) -> usize {
        match serde_json::to_string(messages) {
            Ok(serialized) => self.count(&serialized),
            Err(_) => messages
                .iter()
                .map(|message| self.count(&message.text()))
                .sum(),
        }
    }

    pub fn count_serialized<T: Serialize>(&self, value: &T) -> crate::Result<usize> {
        Ok(self.count(&serde_json::to_string(value)?))
    }
}

impl Default for Tokenizer {
    fn default() -> Self {
        Self::o200k()
    }
}

impl std::fmt::Debug for Tokenizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokenizer")
            .field("encoding", &self.encoding_name)
            .field("exact", &self.is_exact())
            .finish()
    }
}
