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

    /// Approximate vision-token cost of one inline raster image attachment.
    /// Vision models bill images by tile/patch count (~500-1500 tokens), NOT by
    /// BPE-tokenizing megabytes of base64 characters (which would miscount one
    /// 1 MB photo as ~600K tokens and falsely trigger compaction/trimming).
    const INLINE_IMAGE_TOKEN_ESTIMATE: usize = 1_200;

    /// Exact accounting operates on the same serialized messages sent to the
    /// provider, rather than summing user-visible text lengths, while charging
    /// inline base64 image payloads a realistic vision-token estimate instead of
    /// BPE-tokenizing raw base64 strings.
    pub fn count_messages(&self, messages: &[crate::AgentMessage]) -> usize {
        let mut inline_images = 0usize;
        let has_inline_image = messages.iter().any(|m| {
            matches!(&m.content, Some(crate::message::AgentContent::Parts(parts)) if parts.iter().any(|p| {
                matches!(p, crate::message::AgentContentPart::ImageUrl { image_url } if image_url.url.starts_with("data:"))
            }))
        });

        let text_tokens = if has_inline_image {
            let projected: Vec<crate::AgentMessage> = messages
                .iter()
                .map(|m| {
                    let mut clone = m.clone();
                    if let Some(crate::message::AgentContent::Parts(parts)) = &mut clone.content {
                        for part in parts.iter_mut() {
                            if let crate::message::AgentContentPart::ImageUrl { image_url } = part {
                                if image_url.url.starts_with("data:") {
                                    inline_images += 1;
                                    image_url.url = "[inline-image]".into();
                                }
                            }
                        }
                    }
                    clone
                })
                .collect();
            match serde_json::to_string(&projected) {
                Ok(serialized) => self.count(&serialized),
                Err(_) => projected.iter().map(|m| self.count(&m.text())).sum(),
            }
        } else {
            match serde_json::to_string(messages) {
                Ok(serialized) => self.count(&serialized),
                Err(_) => messages
                    .iter()
                    .map(|message| self.count(&message.text()))
                    .sum(),
            }
        };

        text_tokens.saturating_add(inline_images.saturating_mul(Self::INLINE_IMAGE_TOKEN_ESTIMATE))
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
