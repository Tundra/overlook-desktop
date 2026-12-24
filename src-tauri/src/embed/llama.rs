//! llama.cpp running EmbeddingGemma 2: Metal on Apple Silicon, CPU elsewhere.

use std::num::NonZeroU32;
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::token::LlamaToken;
use llama_cpp_2::{send_logs_to_tracing, LogOptions};

use super::{document_prompt, finish, query_prompt, Embedder};

/// One llama.cpp call. Attention spans the whole call, so cost grows faster than its tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub tokens: u32,
    pub sequences: u32,
}

/// About four ~1,500-character chunks per call; one chunk never exceeds the model's 2,048.
pub const INDEXING: Limits = Limits {
    tokens: 2048,
    sequences: 8,
};

pub const QUERY: Limits = Limits {
    tokens: 512,
    sequences: 1,
};

const METAL: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));
const ALL_LAYERS: u32 = 999;

pub struct LlamaEmbedder {
    model: &'static LlamaModel,
    context: LlamaContext<'static>,
    tokens: usize,
    sequences: usize,
}

impl LlamaEmbedder {
    pub fn load(path: &Path, limits: Limits) -> Result<Self, String> {
        let backend = backend()?;
        let model_params =
            LlamaModelParams::default().with_n_gpu_layers(if METAL { ALL_LAYERS } else { 0 });
        let model = LlamaModel::load_from_file(backend, path, &model_params)
            .map_err(|e| format!("could not load the embedding model: {e}"))?;
        // The context borrows the model; both live until this process exits.
        let model: &'static LlamaModel = Box::leak(Box::new(model));

        let tokens = limits.tokens.min(model.n_ctx_train());
        let mut context_params = LlamaContextParams::default()
            .with_embeddings(true)
            .with_n_ctx(NonZeroU32::new(tokens))
            .with_n_batch(tokens)
            .with_n_ubatch(tokens)
            .with_n_seq_max(limits.sequences)
            // One buffer for the whole call, so a single long chunk may use all of it.
            .with_kv_unified(true);
        if !METAL {
            context_params = context_params
                .with_op_offload(false)
                .with_offload_kqv(false);
        }
        let context = model
            .new_context(backend, context_params)
            .map_err(|e| format!("could not start the embedding model: {e}"))?;

        Ok(Self {
            model,
            context,
            tokens: tokens as usize,
            sequences: limits.sequences as usize,
        })
    }

    /// Over-long text is cut to the context instead of failing the call.
    fn tokenize(&self, prompt: &str) -> Vec<LlamaToken> {
        let vocab = self.model.vocab();
        let mut tokens = vocab.tokenize(prompt.as_bytes(), true, false);
        if tokens.len() > self.tokens {
            tokens.truncate(self.tokens);
            if vocab.should_add_eos() {
                if let Some(last) = tokens.last_mut() {
                    *last = vocab.eos();
                }
            }
        }
        tokens
    }

    fn embed(&mut self, prompts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let sequences: Vec<Vec<LlamaToken>> = prompts.iter().map(|p| self.tokenize(p)).collect();
        let lengths: Vec<usize> = sequences.iter().map(Vec::len).collect();
        let max_sequences = i32::try_from(self.sequences).unwrap_or(i32::MAX);

        let mut vectors = Vec::with_capacity(prompts.len());
        for call in pack(&lengths, self.tokens, self.sequences) {
            let count = call.len();
            let mut batch = LlamaBatch::new(self.tokens, max_sequences);
            for (sequence, tokens) in (0_i32..).zip(&sequences[call]) {
                batch
                    .add_sequence(tokens, sequence, false)
                    .map_err(|e| e.to_string())?;
            }
            self.context.clear_kv_cache();
            self.context.decode(&mut batch).map_err(|e| e.to_string())?;
            for sequence in (0_i32..).take(count) {
                let raw = self
                    .context
                    .embeddings_seq_ith(sequence)
                    .map_err(|e| e.to_string())?;
                vectors.push(finish(raw).ok_or("the model returned an unusable vector")?);
            }
        }
        Ok(vectors)
    }
}

impl Embedder for LlamaEmbedder {
    fn embed_documents(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>, String> {
        let prompts: Vec<String> = texts.iter().map(|text| document_prompt(text)).collect();
        self.embed(&prompts)
    }

    fn embed_query(&mut self, query: &str) -> Result<Vec<f32>, String> {
        self.embed(&[query_prompt(query)])?
            .pop()
            .ok_or_else(|| "the model returned nothing".to_owned())
    }
}

/// llama.cpp allows one backend per process.
fn backend() -> Result<&'static LlamaBackend, String> {
    static BACKEND: OnceLock<Result<LlamaBackend, String>> = OnceLock::new();
    BACKEND
        .get_or_init(|| {
            // stdout carries the child's protocol and stderr is the app's log.
            send_logs_to_tracing(LogOptions::default().with_logs_enabled(false));
            LlamaBackend::init().map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Consecutive runs within both limits; an oversized sequence gets a call of its own.
fn pack(lengths: &[usize], tokens: usize, sequences: usize) -> Vec<Range<usize>> {
    let mut calls = Vec::new();
    let mut start = 0;
    let mut used = 0;
    for (index, length) in lengths.iter().enumerate() {
        if index > start && (used + length > tokens || index - start == sequences) {
            calls.push(start..index);
            start = index;
            used = 0;
        }
        used += length;
    }
    if start < lengths.len() {
        calls.push(start..lengths.len());
    }
    calls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_respects_the_token_budget() {
        assert_eq!(
            pack(&[400, 400, 400, 400, 400], 1000, 8),
            [0..2, 2..4, 4..5]
        );
        assert_eq!(pack(&[1000, 1, 1000], 1000, 8), [0..1, 1..2, 2..3]);
        assert_eq!(pack(&[500, 500], 1000, 8).len(), 1);
    }

    #[test]
    fn pack_respects_the_sequence_limit() {
        assert_eq!(pack(&[1; 20], 1000, 8), [0..8, 8..16, 16..20]);
        assert_eq!(pack(&[1, 1, 1], 1000, 1), [0..1, 1..2, 2..3]);
    }

    #[test]
    fn pack_keeps_an_oversized_sequence_alone() {
        assert_eq!(pack(&[10, 5000, 10], 1000, 8), [0..1, 1..2, 2..3]);
        assert_eq!(pack(&[], 1000, 8).len(), 0);
    }

    /// Prints full-speed throughput on transcript-shaped chunks of about 1,500 characters.
    #[test]
    #[ignore = "needs the GGUF; set OVERLOOK_EMBED_MODEL to its path"]
    fn real_model_throughput() {
        let path = std::env::var("OVERLOOK_EMBED_MODEL").expect("OVERLOOK_EMBED_MODEL");
        let mut embedder = LlamaEmbedder::load(Path::new(&path), INDEXING).expect("embedder");
        let chunks = crate::embed::testing::transcript_chunks(160);
        let tokens: usize = chunks
            .iter()
            .map(|chunk| embedder.tokenize(&document_prompt(chunk)).len())
            .sum();
        let per_call = crate::embed::throttle::FULL_CHUNKS as usize;
        let refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
        embedder
            .embed_documents(&refs[..per_call])
            .expect("warm up");

        let started = std::time::Instant::now();
        for batch in refs.chunks(per_call) {
            embedder.embed_documents(batch).expect("embed");
        }
        let secs = started.elapsed().as_secs_f64();
        #[allow(clippy::cast_precision_loss)]
        let (count, tokens) = (chunks.len() as f64, tokens as f64);
        println!(
            "{count} chunks, {:.0} tokens/chunk, {secs:.2} s: {:.1} chunks/s, {:.0} tokens/s",
            tokens / count,
            count / secs,
            tokens / secs
        );
    }

    fn dot(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b).map(|(x, y)| x * y).sum()
    }

    fn assert_unit(vector: &[f32]) {
        assert_eq!(vector.len(), crate::embed::DIMENSIONS);
        assert!(vector.iter().all(|v| v.is_finite()));
        assert!((dot(vector, vector).sqrt() - 1.0).abs() < 1e-4);
    }

    /// `OVERLOOK_EMBED_MODEL=/path/to/embeddinggemma-2-Q8_0.gguf cargo test -- --ignored real_model`
    #[test]
    #[ignore = "needs the GGUF; set OVERLOOK_EMBED_MODEL to its path"]
    fn real_model_ranks_the_matching_document_first() {
        let path = std::env::var("OVERLOOK_EMBED_MODEL").expect("OVERLOOK_EMBED_MODEL");
        let mut documents =
            LlamaEmbedder::load(Path::new(&path), INDEXING).expect("indexing embedder");
        let mut queries = LlamaEmbedder::load(Path::new(&path), QUERY).expect("query embedder");

        let long = "[2026-03-02] Ada: and another thing about the lease renewal. ".repeat(400);
        let texts = [
            "[2026-05-01] Sam: dinner on Friday at 7? I booked the ramen place on Valencia\n\
             [2026-05-01] me: perfect, see you there",
            "[2026-04-11] Priya: the flight to Lisbon leaves at 6am, gate B12\n\
             [2026-04-11] me: ugh, I'll set three alarms",
            "[2026-02-20] Dad: the plumber fixed the leak under the kitchen sink",
            long.as_str(),
        ];
        let vectors = documents.embed_documents(&texts).expect("documents");
        assert_eq!(vectors.len(), texts.len());
        for vector in &vectors {
            assert_unit(vector);
        }

        let query = queries
            .embed_query("when is dinner with sam")
            .expect("query");
        assert_unit(&query);
        let scores: Vec<f32> = vectors.iter().map(|v| dot(&query, v)).collect();
        assert!(
            scores[0] > scores[1] + 0.05 && scores[0] > scores[2] + 0.05 && scores[0] > scores[3],
            "dinner should rank first: {scores:?}"
        );

        let alone = documents.embed_documents(&texts[1..2]).expect("alone");
        assert!(
            dot(&alone[0], &vectors[1]) > 0.999,
            "a chunk embeds the same alone and in a batch"
        );
    }
}
