//! The architecture numbers at the front of a GGUF file: layer count, attention heads, trained context and how the model
//! caches attention. Cogitator reads them from the first megabyte of a file (a range request, never the whole download) so
//! the model browser can work out how much memory a context window costs and how many layers a GPU can hold.
//!
//! The header is `GGUF`, a version, a tensor count, a key count, then typed key/value pairs. Architecture keys come before
//! the tokenizer's large arrays, so a truncated prefix is almost always enough; the reader stops at the first thing it
//! cannot finish and returns what it has.

use std::collections::HashMap;

/// How many bytes of the file's front to ask for.
pub const PREFIX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Dims {
    pub arch: String,
    pub layers: u32,
    pub context: u64,
    pub embedding: u32,
    pub heads: u32,
    pub kv_heads: u32,
    pub key_len: u32,
    pub value_len: u32,
    pub experts: u32,
    pub experts_used: u32,
    /// Sliding-window attention: the window, and every Nth layer that still sees the whole context.
    pub window: Option<u32>,
    pub window_pattern: Option<u32>,
    /// Hybrid models that use full attention only on every Nth layer (the rest keep a fixed-size state).
    pub full_every: Option<u32>,
}

#[derive(Debug, Clone)]
enum Val {
    Num(u64),
    Text(String),
    /// An array: the number of elements and, for numbers, the largest one (head counts can differ by layer).
    List { max: Option<u64> },
    Skipped,
}

struct Cursor<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let s = self.b.get(self.at..end)?;
        self.at = end;
        Some(s)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn text(&mut self) -> Option<String> {
        let n = self.u64()? as usize;
        if n > 1 << 20 {
            return None;
        }
        Some(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    /// A scalar of GGUF type `t`; numbers come back widened to u64 (floats and signed values are not needed here).
    fn scalar(&mut self, t: u32) -> Option<Val> {
        Some(match t {
            0 | 1 | 7 => Val::Num(self.take(1)?[0] as u64),
            2 | 3 => Val::Num(u16::from_le_bytes(self.take(2)?.try_into().ok()?) as u64),
            4 | 5 => Val::Num(self.u32()? as u64),
            6 => {
                self.take(4)?;
                Val::Skipped
            }
            8 => Val::Text(self.text()?),
            10 | 11 => Val::Num(self.u64()?),
            12 => {
                self.take(8)?;
                Val::Skipped
            }
            _ => return None,
        })
    }
    fn value(&mut self, t: u32) -> Option<Val> {
        if t != 9 {
            return self.scalar(t);
        }
        let inner = self.u32()?;
        let len = self.u64()?;
        let fixed = match inner {
            0 | 1 | 7 => Some(1usize),
            2 | 3 => Some(2),
            4..=6 => Some(4),
            10..=12 => Some(8),
            _ => None,
        };
        if let Some(width) = fixed {
            let total = (len as usize).checked_mul(width)?;
            let raw = self.take(total)?;
            let max = (matches!(inner, 4 | 5) && len <= 4096).then(|| raw.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c) as u64).max().unwrap_or(0));
            return Some(Val::List { max });
        }
        if inner != 8 {
            return None;
        }
        for _ in 0..len {
            let n = self.u64()? as usize;
            self.take(n)?;
        }
        Some(Val::List { max: None })
    }
}

/// Reads the architecture numbers from the front of a GGUF file. `None` when the bytes are not a GGUF header or name no
/// architecture; a prefix that ends early still yields whatever came before the cut.
pub fn read_dims(bytes: &[u8]) -> Option<Dims> {
    let mut c = Cursor { b: bytes, at: 0 };
    if c.take(4)? != b"GGUF" {
        return None;
    }
    let version = c.u32()?;
    if !(2..=3).contains(&version) {
        return None;
    }
    c.u64()?;
    let count = c.u64()?;
    let mut found: HashMap<String, Val> = HashMap::new();
    for _ in 0..count {
        let Some(key) = c.text() else { break };
        // Everything the browser needs precedes the tokenizer; stop before its big arrays.
        if key.starts_with("tokenizer.") && found.contains_key("general.architecture") {
            break;
        }
        let Some(t) = c.u32() else { break };
        let Some(v) = c.value(t) else { break };
        found.insert(key, v);
    }
    let arch = match found.get("general.architecture")? {
        Val::Text(s) => s.clone(),
        _ => return None,
    };
    let num = |suffix: &str| -> Option<u64> {
        match found.get(&format!("{arch}.{suffix}"))? {
            Val::Num(n) => Some(*n),
            Val::List { max, .. } => *max,
            _ => None,
        }
    };
    let layers = num("block_count")? as u32;
    let embedding = num("embedding_length").unwrap_or(0) as u32;
    let heads = num("attention.head_count").unwrap_or(0) as u32;
    let kv_heads = num("attention.head_count_kv").map(|n| n as u32).filter(|n| *n > 0).unwrap_or(heads);
    let fallback_len = embedding.checked_div(heads).unwrap_or(0);
    let key_len = num("attention.key_length").map(|n| n as u32).filter(|n| *n > 0).unwrap_or(fallback_len);
    let value_len = num("attention.value_length").map(|n| n as u32).filter(|n| *n > 0).unwrap_or(key_len);
    Some(Dims {
        arch: arch.clone(),
        layers,
        context: num("context_length").unwrap_or(0),
        embedding,
        heads,
        kv_heads,
        key_len,
        value_len,
        experts: num("expert_count").unwrap_or(0) as u32,
        experts_used: num("expert_used_count").unwrap_or(0) as u32,
        window: num("attention.sliding_window").map(|n| n as u32).filter(|n| *n > 0),
        window_pattern: num("attention.sliding_window_pattern").map(|n| n as u32).filter(|n| *n > 1),
        full_every: num("full_attention_interval").map(|n| n as u32).filter(|n| *n > 1),
    })
}

impl Dims {
    /// Layers that keep a growing attention cache, and layers that keep only a window of it.
    fn cache_layers(&self) -> (f64, f64) {
        let layers = self.layers as f64;
        if let Some(n) = self.full_every {
            return ((layers / n as f64).ceil(), 0.0);
        }
        match (self.window, self.window_pattern) {
            (Some(_), Some(n)) => {
                let global = (layers / n as f64).ceil();
                (global, layers - global)
            }
            _ => (layers, 0.0),
        }
    }

    /// Attention cache for `ctx` tokens at 16 bits per value, in MB. An estimate: it ignores the small fixed state of hybrid
    /// layers and assumes the server keeps a full-size cache for the whole window.
    pub fn kv_mb(&self, ctx: u64) -> u64 {
        let per_token_layer = self.kv_heads as f64 * (self.key_len + self.value_len) as f64 * 2.0;
        let (full, local) = self.cache_layers();
        let local_tokens = self.window.map_or(ctx, |w| ctx.min(w as u64)) as f64;
        let bytes = per_token_layer * (full * ctx as f64 + local * local_tokens);
        (bytes / 1_048_576.0).ceil() as u64
    }

    pub fn is_moe(&self) -> bool {
        self.experts > 1
    }
}

/// A minimal GGUF header for tests, here and in the integration tests.
#[doc(hidden)]
pub fn build_header(arch: &str, kv: &[(&str, u32, Vec<u8>)]) -> Vec<u8> {
    fn text(s: &str) -> Vec<u8> {
        let mut v = (s.len() as u64).to_le_bytes().to_vec();
        v.extend_from_slice(s.as_bytes());
        v
    }
    let mut out = b"GGUF".to_vec();
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&((kv.len() + 1) as u64).to_le_bytes());
    out.extend(text("general.architecture"));
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend(text(arch));
    for (k, t, v) in kv {
        out.extend(text(&format!("{arch}.{k}")));
        out.extend_from_slice(&t.to_le_bytes());
        out.extend_from_slice(v);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32v(n: u32) -> Vec<u8> {
        n.to_le_bytes().to_vec()
    }

    #[test]
    fn reads_a_llama_style_header() {
        let bytes = build_header(
            "llama",
            &[("block_count", 4, u32v(32)), ("context_length", 4, u32v(131072)), ("embedding_length", 4, u32v(4096)), ("attention.head_count", 4, u32v(32)), ("attention.head_count_kv", 4, u32v(8))],
        );
        let d = read_dims(&bytes).unwrap();
        assert_eq!((d.arch.as_str(), d.layers, d.context, d.kv_heads, d.key_len, d.value_len), ("llama", 32, 131072, 8, 128, 128));
        // 32 layers x 8 heads x (128 + 128) x 2 bytes = 128 KiB per token: 8192 tokens is 1 GiB.
        assert_eq!(d.kv_mb(8192), 1024);
        assert!(!d.is_moe());
    }

    #[test]
    fn stops_cleanly_at_the_tokenizer_or_a_cut() {
        let mut bytes = build_header("qwen3", &[("block_count", 4, u32v(48)), ("attention.head_count", 4, u32v(32)), ("embedding_length", 4, u32v(2048)), ("expert_count", 4, u32v(128))]);
        // A tokenizer key with a string array that is cut off in the middle.
        let key = b"tokenizer.ggml.tokens";
        bytes.extend_from_slice(&(key.len() as u64).to_le_bytes());
        bytes.extend_from_slice(key);
        bytes.extend_from_slice(&9u32.to_le_bytes());
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(&200_000u64.to_le_bytes());
        bytes.extend_from_slice(&5u64.to_le_bytes());
        bytes.extend_from_slice(b"ab");
        let d = read_dims(&bytes).unwrap();
        assert_eq!((d.layers, d.experts), (48, 128));
        assert!(d.is_moe());
        assert_eq!(d.kv_heads, d.heads, "no separate kv head count means one per head");
        // A header whose key count promises more than the bytes hold still parses what is there.
        assert!(read_dims(&bytes[..bytes.len() - 6]).is_some());
    }

    #[test]
    fn per_layer_head_counts_use_the_largest() {
        let mut arr = u32v(4);
        arr.extend_from_slice(&3u64.to_le_bytes());
        for n in [2u32, 8, 4] {
            arr.extend(u32v(n));
        }
        let bytes = build_header("gemma4", &[("block_count", 4, u32v(3)), ("attention.head_count", 4, u32v(16)), ("attention.head_count_kv", 9, arr), ("embedding_length", 4, u32v(2048))]);
        assert_eq!(read_dims(&bytes).unwrap().kv_heads, 8);
    }

    #[test]
    fn sliding_window_and_hybrid_models_cache_less() {
        let full = Dims { layers: 40, kv_heads: 8, key_len: 128, value_len: 128, ..Default::default() };
        let swa = Dims { window: Some(1024), window_pattern: Some(6), ..full.clone() };
        let hybrid = Dims { full_every: Some(4), ..full.clone() };
        assert!(swa.kv_mb(32768) < full.kv_mb(32768) / 4, "{} vs {}", swa.kv_mb(32768), full.kv_mb(32768));
        assert_eq!(hybrid.kv_mb(32768), full.kv_mb(32768) / 4);
        assert_eq!(swa.kv_mb(512), full.kv_mb(512), "inside the window nothing is saved");
    }

    #[test]
    fn rejects_other_bytes() {
        assert!(read_dims(b"not a gguf file at all").is_none());
        assert!(read_dims(b"GGUF").is_none());
        assert!(read_dims(&build_header("llama", &[])).is_none(), "no block count means no usable dimensions");
    }
}
