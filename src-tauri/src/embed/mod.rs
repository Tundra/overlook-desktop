//! On-device embeddings for semantic search: the model runtime, the indexer
//! child process, the query helper and the supervisor that runs them.
//! Message text is embedded on this Mac and never sent to an embedding service.
//!
//! The model only ever loads in a child process (`--index`, `--embed-queries`),
//! so a llama.cpp crash cannot take down the app and its memory goes away with
//! the child.

pub mod child;
pub mod indexer;
pub mod llama;
pub mod model;
pub mod query;
pub mod signals;
pub mod supervisor;
pub mod throttle;

/// Stored with every vector; a change re-embeds everything in the background.
pub const MODEL_ID: &str = "embeddinggemma-2-q8_0@256";
/// The model's 768 dimensions, cut with MRL.
pub const DIMENSIONS: usize = 256;

const DOCUMENT_PREFIX: &str = "title: none | text: ";
const QUERY_PREFIX: &str = "task: search result | query: ";

/// Vectors come back truncated to [`DIMENSIONS`] and L2-normalized, one per text and in order.
pub trait Embedder {
    fn embed_documents(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String>;
    fn embed_query(&mut self, query: &str) -> Result<Vec<f32>, String>;
}

pub(crate) fn document_prompt(text: &str) -> String {
    format!("{DOCUMENT_PREFIX}{text}")
}

pub(crate) fn query_prompt(query: &str) -> String {
    format!("{QUERY_PREFIX}{query}")
}

/// MRL truncation, then L2 normalization. `None` for output that is short, zero or not finite.
pub fn finish(raw: &[f32]) -> Option<Vec<f32>> {
    let head = raw.get(..DIMENSIONS)?;
    let norm = head
        .iter()
        .map(|v| f64::from(*v) * f64::from(*v))
        .sum::<f64>()
        .sqrt();
    if !norm.is_finite() || norm == 0.0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    Some(head.iter().map(|v| (f64::from(*v) / norm) as f32).collect())
}

/// Synthetic chunks for the benchmarks that need the real model.
#[doc(hidden)]
pub mod testing {
    const WORDS: &[&str] = &[
        "dinner", "tomorrow", "the", "flight", "lease", "about", "landlord", "ramen", "friday",
        "can", "you", "send", "me", "that", "photo", "from", "weekend", "running", "late", "sorry",
        "meeting", "moved", "to", "three", "sounds", "good", "see", "there", "did", "plumber",
        "call", "back", "yet", "I", "think", "we", "should", "book", "tickets", "before", "prices",
        "go", "up", "again", "haha", "ok", "love", "it", "what", "time", "works", "for", "mom",
    ];
    const SENDERS: &[&str] = &["me", "Sam Okafor", "Priya", "Dad", "+15551234567"];

    /// Deterministic `[date] sender: text` transcripts of about 1,500 characters each.
    pub fn transcript_chunks(count: usize) -> Vec<String> {
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = |bound: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(seed >> 33).unwrap_or(0) % bound
        };
        (0..count)
            .map(|_| {
                let mut lines: Vec<String> = Vec::new();
                while lines.iter().map(String::len).sum::<usize>() < 1400 {
                    let day = 1 + next(28);
                    let sender = SENDERS[next(SENDERS.len())];
                    let words: Vec<&str> = (0..4 + next(18))
                        .map(|_| WORDS[next(WORDS.len())])
                        .collect();
                    lines.push(format!("[2026-05-{day:02}] {sender}: {}", words.join(" ")));
                }
                lines.join("\n")
            })
            .collect()
    }
}

/// Serializes tests that start processes: a concurrent fork makes exec of a new script fail (ETXTBSY).
#[cfg(test)]
pub(crate) static SPAWN_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    fn norm(vector: &[f32]) -> f32 {
        vector.iter().map(|v| v * v).sum::<f32>().sqrt()
    }

    #[test]
    fn finish_truncates_then_normalizes() {
        let mut raw = vec![0.0_f32; 768];
        raw[0] = 3.0;
        raw[1] = 4.0;
        raw[DIMENSIONS] = 100.0;

        let vector = finish(&raw).expect("vector");
        assert_eq!(vector.len(), DIMENSIONS);
        assert!((vector[0] - 0.6).abs() < 1e-6);
        assert!((vector[1] - 0.8).abs() < 1e-6);
        assert!((norm(&vector) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn finish_handles_the_scale_the_model_returns() {
        let raw: Vec<f32> = (0..768_u16)
            .map(|i| f32::from(i % 7) * 30.0 - 80.0)
            .collect();
        let vector = finish(&raw).expect("vector");
        assert!((norm(&vector) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn finish_rejects_unusable_output() {
        assert_eq!(finish(&[1.0; DIMENSIONS - 1]), None);
        assert_eq!(finish(&[0.0; 768]), None);
        let mut raw = vec![1.0_f32; 768];
        raw[3] = f32::NAN;
        assert_eq!(finish(&raw), None);
        raw[3] = f32::INFINITY;
        assert_eq!(finish(&raw), None);
    }

    #[test]
    fn prompts_carry_the_model_prefixes() {
        assert_eq!(document_prompt("hi"), "title: none | text: hi");
        assert_eq!(query_prompt("hi"), "task: search result | query: hi");
    }
}
