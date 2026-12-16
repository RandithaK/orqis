use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use tokenizers::models::bpe::BPE;
use tokenizers::normalizers::replace::{Replace, ReplacePattern};
use tokenizers::normalizers::unicode::NFC;
use tokenizers::normalizers::utils::{Lowercase, Sequence as NormSequence};
use tokenizers::normalizers::NormalizerWrapper;
use tokenizers::pre_tokenizers::byte_level::ByteLevel;
use tokenizers::pre_tokenizers::sequence::Sequence as PreSequence;
use tokenizers::pre_tokenizers::split::{Split, SplitPattern};
use tokenizers::pre_tokenizers::PreTokenizerWrapper;
use tokenizers::{SplitDelimiterBehavior, Tokenizer};

pub struct ClipTokenizer {
    tok: Tokenizer,
    bos_id: u32,
    eos_id: u32,
    pad_id: u32,
}

impl ClipTokenizer {
    pub fn from_dir(folder: &Path) -> Result<Self> {
        let vocab_path = folder.join("vocab.json");
        let merges_path = folder.join("merges.txt");

        let vocab_str = std::fs::read_to_string(&vocab_path)
            .with_context(|| format!("reading {}", vocab_path.display()))?;
        let vocab: HashMap<String, u32> = serde_json::from_str(&vocab_str)
            .with_context(|| format!("parsing {}", vocab_path.display()))?;

        let eos_tok = "<|endoftext|>";
        let bos_tok = "<|startoftext|>";
        let bos_id = *vocab
            .get(bos_tok)
            .ok_or_else(|| anyhow!("missing {} in {}", bos_tok, vocab_path.display()))?;
        let eos_id = *vocab
            .get(eos_tok)
            .ok_or_else(|| anyhow!("missing {} in {}", eos_tok, vocab_path.display()))?;

        let mut pad_tok = eos_tok.to_string();
        let special_path = folder.join("special_tokens_map.json");
        if special_path.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&special_path) {
                if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                    if let Some(p) = val.get("pad_token") {
                        if let Some(s) = p.as_str() {
                            pad_tok = s.to_string();
                        } else if let Some(s) = p.get("content").and_then(|c| c.as_str()) {
                            pad_tok = s.to_string();
                        }
                    }
                }
            }
        }
        let pad_id = *vocab.get(&pad_tok).unwrap_or(&eos_id);

        let bpe = BPE::from_file(
            &vocab_path.to_string_lossy(),
            &merges_path.to_string_lossy(),
        )
        .unk_token(eos_tok.to_string())
        .end_of_word_suffix("</w>".to_string())
        .continuing_subword_prefix(String::new())
        .fuse_unk(false)
        .build()
        .map_err(|e| anyhow!("building CLIP BPE tokenizer: {e}"))?;

        let mut tok = Tokenizer::new(bpe);
        let replace = Replace::new(ReplacePattern::Regex(r"\s+".to_string()), " ")
            .map_err(|e| anyhow!("creating whitespace normalizer: {e}"))?;
        tok.with_normalizer(Some(NormSequence::new(vec![
            NormalizerWrapper::NFC(NFC),
            NormalizerWrapper::Replace(replace),
            NormalizerWrapper::Lowercase(Lowercase),
        ])));

        let split = Split::new(
            SplitPattern::Regex(
                r"'s|'t|'re|'ve|'m|'ll|'d|[\p{L}]+|[\p{N}]|[^\s\p{L}\p{N}]+".to_string(),
            ),
            SplitDelimiterBehavior::Removed,
            true,
        )
        .map_err(|e| anyhow!("creating CLIP regex split pre-tokenizer: {e}"))?;
        tok.with_pre_tokenizer(Some(PreSequence::new(vec![
            PreTokenizerWrapper::Split(split),
            PreTokenizerWrapper::ByteLevel(ByteLevel::new(false, false, false)),
        ])));

        Ok(Self {
            tok,
            bos_id,
            eos_id,
            pad_id,
        })
    }

    pub fn encode(&self, text: &str, max_len: usize) -> Result<Vec<i64>> {
        let encoding = self
            .tok
            .encode(text, false)
            .map_err(|e| anyhow!("tokenizing prompt: {e}"))?;
        let cap = max_len.saturating_sub(2);
        let mut ids = Vec::with_capacity(max_len);
        ids.push(self.bos_id as i64);
        for &id in encoding.get_ids().iter().take(cap) {
            ids.push(id as i64);
        }
        ids.push(self.eos_id as i64);
        while ids.len() < max_len {
            ids.push(self.pad_id as i64);
        }
        Ok(ids)
    }
}
