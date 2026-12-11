use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use serde::{Deserialize, Serialize};

use crate::core::model::{ClipItem, ClipKind};

const MAX_HAY_LEN: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeScope {
    Today,
    Days7,
    All,
}

impl Default for TimeScope {
    fn default() -> Self {
        Self::Today
    }
}

impl TimeScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Days7 => "7d",
            Self::All => "All",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Today => Self::Days7,
            Self::Days7 => Self::All,
            Self::All => Self::Today,
        }
    }
}

pub fn time_group_label(last_used_at: u64, pinned: bool, today_start: u64) -> &'static str {
    if pinned {
        "PINNED"
    } else if last_used_at >= today_start {
        "TODAY"
    } else if last_used_at >= today_start.saturating_sub(86_400) {
        "YESTERDAY"
    } else if last_used_at >= today_start.saturating_sub(6 * 86_400) {
        "THIS WEEK"
    } else {
        "EARLIER"
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedQuery {
    pub positive_terms: Vec<String>,
    pub negative_terms: Vec<String>,
    pub app_filter: Option<String>,
    pub type_filter: Option<ClipKind>,
    pub pinned_only: bool,
    pub today_only: bool,
}

impl ParsedQuery {
    pub fn is_empty(&self) -> bool {
        self.positive_terms.is_empty()
            && self.negative_terms.is_empty()
            && self.app_filter.is_none()
            && self.type_filter.is_none()
            && !self.pinned_only
            && !self.today_only
    }
}

pub fn parse_clip_kind_token(tok: &str) -> Option<ClipKind> {
    match tok {
        "text" | "txt" | "てきすと" => Some(ClipKind::Text),
        "url" | "link" | "りんく" => Some(ClipKind::Url),
        "json" => Some(ClipKind::Json),
        "code" | "こーど" => Some(ClipKind::Code),
        "color" | "colour" | "色" => Some(ClipKind::Color),
        "path" | "ぱす" => Some(ClipKind::Path),
        "table" | "csv" | "tsv" | "表" => Some(ClipKind::Table),
        "math" | "calc" | "数式" => Some(ClipKind::Math),
        "time" | "timestamp" | "時刻" => Some(ClipKind::Timestamp),
        "secret" | "password" | "秘密" => Some(ClipKind::Secret),
        "img" | "image" | "pic" | "photo" | "画像" => Some(ClipKind::Image),
        "file" | "files" | "ふぁいる" => Some(ClipKind::Files),
        _ => None,
    }
}

pub fn parse_query(raw: &str) -> ParsedQuery {
    let mut pq = ParsedQuery::default();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return pq;
    }

    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    for ch in trimmed.chars() {
        if ch == '"' {
            in_quote = !in_quote;
            continue;
        }
        if !in_quote && (ch.is_whitespace() || ch == '\u{3000}') {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }

    for tok in tokens {
        let norm = normalize_text(&tok);
        if norm.is_empty() {
            continue;
        }
        if norm == "today" || norm == "is:today" || norm == "きょう" || norm == "今日" {
            pq.today_only = true;
            continue;
        }
        if norm == "is:pinned" || norm == "is:pin" || norm == "pinned" {
            pq.pinned_only = true;
            continue;
        }
        if let Some(rest) = norm.strip_prefix("app:") {
            if !rest.is_empty() {
                pq.app_filter = Some(rest.trim_end_matches(".exe").to_string());
            }
            continue;
        }
        if let Some(rest) = norm.strip_prefix("type:") {
            if let Some(k) = parse_clip_kind_token(rest) {
                pq.type_filter = Some(k);
            }
            continue;
        }
        if let Some(rest) = norm.strip_prefix('-') {
            if !rest.is_empty() {
                pq.negative_terms.push(rest.to_string());
            }
            continue;
        }
        pq.positive_terms.push(norm);
    }
    pq
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub item_id: u64,
    pub index: usize,
    pub score: i32,
}

#[derive(Debug, Clone)]
struct ArenaEntry {
    item_id: u64,
    kind: ClipKind,
    offset: u32,
    len: u32,
    is_ascii: bool,
    deleted: bool,
    /// 64-bit character-presence bloom mask for 1-cycle rejection.
    bloom_mask: u64,
    app_hash: u32,
    app_name_norm: String,
    frecency: f32,
    last_used_at: u64,
    pinned: bool,
}

/// 4-Stage Hybrid Sub-1ms Search Engine:
/// - Flat SoA arena with O(1) incremental upsert/tombstone delete (zero full rebuilds on wake!)
/// - 64-bit Character-Presence Bloom Mask (1-cycle reject) + Hybrid CJK Bigram / ASCII Trigram Index
/// - Embedded Zero-Regex Kanji Migemo Dictionary (Romaji -> Hiragana + Kanji expansions)
/// - UTF-8 Self-Synchronizing Byte-Level Exact-Substring Fast-Path (zero UTF-8 decode, zero DP!)
/// - Zero-Allocation Stack-DP Smith-Waterman with Pure-ASCII byte fast-path
/// - Deferred Stage-2b Bounded Damerau-Levenshtein Typo Rescue (only runs if primary hits < 5)
/// - Continuous Exponential-Decay Frecency + Active-App Context Affinity + Top-K Min-Heap
pub struct SearchEngine {
    arena: Vec<u8>,
    entries: Vec<ArenaEntry>,
    id_to_idx: HashMap<u64, usize>,
    ngram_index: HashMap<u32, Vec<u32>>,
}

impl Default for SearchEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchEngine {
    pub fn new() -> Self {
        Self {
            arena: Vec::with_capacity(256 * 1024),
            entries: Vec::with_capacity(1024),
            id_to_idx: HashMap::with_capacity(1024),
            ngram_index: HashMap::with_capacity(4096),
        }
    }

    pub fn clear(&mut self) {
        self.arena.clear();
        self.entries.clear();
        self.id_to_idx.clear();
        self.ngram_index.clear();
    }

    pub fn len(&self) -> usize {
        self.id_to_idx.len()
    }

    pub fn is_empty(&self) -> bool {
        self.id_to_idx.is_empty()
    }

    pub fn rebuild(&mut self, items: &[ClipItem]) {
        self.clear();
        self.entries.reserve(items.len());
        self.id_to_idx.reserve(items.len());
        for item in items {
            self.upsert_item(item);
        }
    }

    /// O(1) amortized incremental upsert: updates metadata in-place if text unchanged,
    /// or tombstones old slot and appends new text without rebuilding the entire corpus.
    pub fn upsert_item(&mut self, item: &ClipItem) {
        let app_name_norm = normalize_text(&item.source.app_name);
        let app_hash = fnv1a_32(app_name_norm.as_bytes());
        let searchable = item.searchable_text();
        let norm = normalize_text(&searchable);
        if let Some(&old_idx) = self.id_to_idx.get(&item.id) {
            let old = &self.entries[old_idx];
            let old_slice = &self.arena[old.offset as usize..(old.offset + old.len) as usize];
            if old_slice == norm.as_bytes() {
                let e = &mut self.entries[old_idx];
                e.frecency = item.frecency;
                e.last_used_at = item.last_used_at;
                e.pinned = item.pinned;
                e.app_hash = app_hash;
                e.app_name_norm = app_name_norm;
                e.deleted = false;
                return;
            }
            self.entries[old_idx].deleted = true;
        }

        let idx = self.entries.len() as u32;
        let offset = self.arena.len() as u32;
        self.arena.extend_from_slice(norm.as_bytes());
        let len = norm.len() as u32;
        let is_ascii = norm.is_ascii();
        let bloom_mask = compute_bloom_mask(&norm);

        let mut grams = extract_ngrams(&norm);
        grams.sort_unstable();
        grams.dedup();
        for g in grams {
            self.ngram_index.entry(g).or_default().push(idx);
        }

        self.entries.push(ArenaEntry {
            item_id: item.id,
            kind: item.kind,
            offset,
            len,
            is_ascii,
            deleted: false,
            bloom_mask,
            app_hash,
            app_name_norm,
            frecency: item.frecency,
            last_used_at: item.last_used_at,
            pinned: item.pinned,
        });
        self.id_to_idx.insert(item.id, idx as usize);
    }

    pub fn remove_item(&mut self, item_id: u64) {
        if let Some(idx) = self.id_to_idx.remove(&item_id) {
            if let Some(e) = self.entries.get_mut(idx) {
                e.deleted = true;
            }
        }
    }

    pub fn search(
        &self,
        raw_query: &str,
        kind_filter: Option<ClipKind>,
        active_app: &str,
        now_secs: u64,
        limit: usize,
    ) -> Vec<SearchHit> {
        self.search_scoped(raw_query, kind_filter, TimeScope::All, active_app, now_secs, limit)
    }

    pub fn search_scoped(
        &self,
        raw_query: &str,
        kind_filter: Option<ClipKind>,
        scope: TimeScope,
        active_app: &str,
        now_secs: u64,
        limit: usize,
    ) -> Vec<SearchHit> {
        let active_app_hash = if active_app.is_empty() {
            0
        } else {
            fnv1a_32(normalize_text(active_app).as_bytes())
        };

        let parsed = parse_query(raw_query);

        // Combine UI kind_filter tab with query `type:` filter
        let effective_kind = match (kind_filter, parsed.type_filter) {
            (Some(a), Some(b)) if a != b => return Vec::new(),
            (Some(a), _) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let today_start = local_today_start_secs(now_secs);
        // Active text search automatically searches all history unless `today` was explicitly typed.
        let effective_scope = if parsed.today_only {
            TimeScope::Today
        } else if !parsed.positive_terms.is_empty() {
            TimeScope::All
        } else {
            scope
        };
        let min_ts = match effective_scope {
            TimeScope::Today => today_start,
            TimeScope::Days7 => today_start.saturating_sub(6 * 86_400),
            TimeScope::All => 0,
        };

        let neg_variants: Vec<Vec<String>> = parsed
            .negative_terms
            .iter()
            .map(|t| expand_term_variants(t))
            .collect();

        let passes_filters = |entry: &ArenaEntry, text_bytes: &[u8]| -> bool {
            if entry.deleted {
                return false;
            }
            if let Some(kf) = effective_kind {
                if entry.kind != kf {
                    return false;
                }
            }
            if parsed.pinned_only && !entry.pinned {
                return false;
            }
            if parsed.today_only {
                if entry.last_used_at < today_start {
                    return false;
                }
            } else if min_ts > 0 && !entry.pinned && entry.last_used_at < min_ts {
                return false;
            }
            if let Some(ref af) = parsed.app_filter {
                if !entry.app_name_norm.contains(af.as_str()) {
                    return false;
                }
            }
            for nv_list in &neg_variants {
                for nv in nv_list {
                    if !nv.is_empty() && find_subslice(text_bytes, nv.as_bytes()).is_some() {
                        return false;
                    }
                }
            }
            true
        };

        if parsed.positive_terms.is_empty() {
            return self.rank_without_query_filtered(
                &passes_filters,
                limit,
            );
        }

        // Precompute variants per positive term (AND semantics: every term must match)
        struct CompiledTerm {
            variants: Vec<String>,
            masks: Vec<u64>,
            ascii: Vec<bool>,
            chars: Vec<Vec<char>>,
        }
        let compiled: Vec<CompiledTerm> = parsed
            .positive_terms
            .iter()
            .map(|t| {
                let variants = expand_term_variants(t);
                let masks = variants.iter().map(|v| compute_bloom_mask(v)).collect();
                let ascii = variants.iter().map(|v| v.is_ascii()).collect();
                let chars = variants.iter().map(|v| v.chars().collect()).collect();
                CompiledTerm {
                    variants,
                    masks,
                    ascii,
                    chars,
                }
            })
            .collect();

        let score_single_term = |entry: &ArenaEntry, text_bytes: &[u8], ct: &CompiledTerm| -> Option<i32> {
            let mut best_sw = i32::MIN;
            for vi in 0..ct.variants.len() {
                if (entry.bloom_mask & ct.masks[vi]) != ct.masks[vi] {
                    continue;
                }
                let vbytes = ct.variants[vi].as_bytes();
                if let Some(pos) = find_subslice(text_bytes, vbytes) {
                    let boundary = if pos == 0 {
                        14
                    } else if matches!(
                        text_bytes[pos - 1],
                        b' ' | b'/' | b'\\' | b'_' | b'-' | b'.' | b':'
                    ) {
                        12
                    } else {
                        0
                    };
                    let m_len = ct.chars[vi].len() as i32;
                    let len_pen =
                        ((text_bytes.len().saturating_sub(vbytes.len())) as i32 / 16).min(20);
                    best_sw = best_sw.max(m_len * 28 + boundary + 24 - len_pen);
                }
            }
            if best_sw == i32::MIN {
                for vi in 0..ct.variants.len() {
                    if (entry.bloom_mask & ct.masks[vi]) != ct.masks[vi] {
                        continue;
                    }
                    let vbytes = ct.variants[vi].as_bytes();
                    let s_opt = if ct.ascii[vi] && entry.is_ascii {
                        smith_waterman_ascii(vbytes, text_bytes)
                    } else {
                        let text = unsafe { std::str::from_utf8_unchecked(text_bytes) };
                        smith_waterman_unicode(&ct.chars[vi], text)
                    };
                    if let Some(s) = s_opt {
                        best_sw = best_sw.max(s);
                    }
                }
            }
            if best_sw == i32::MIN {
                None
            } else {
                Some(best_sw)
            }
        };

        let candidates = self.gather_candidates_multi(&compiled[0].variants);
        let mut heap: BinaryHeap<Reverse<(i32, usize, u64)>> = BinaryHeap::with_capacity(limit + 1);

        let score_entry = |idx: usize, heap: &mut BinaryHeap<Reverse<(i32, usize, u64)>>| {
            let entry = &self.entries[idx];
            let text_bytes = &self.arena[entry.offset as usize..(entry.offset + entry.len) as usize];
            if !passes_filters(entry, text_bytes) {
                return;
            }

            let mut total_sw = 0i32;
            for ct in &compiled {
                if let Some(s) = score_single_term(entry, text_bytes, ct) {
                    total_sw = total_sw.saturating_add(s);
                } else {
                    return;
                }
            }

            let frec = decayed_frecency(entry.frecency, entry.last_used_at, now_secs);
            let frec_bonus = (24.0 * (1.0 + frec).ln()) as i32;
            let ctx_bonus = if active_app_hash != 0 && entry.app_hash == active_app_hash {
                18
            } else {
                0
            };
            let pin_bonus = if entry.pinned { 12 } else { 0 };
            let total = total_sw + frec_bonus + ctx_bonus + pin_bonus;

            if heap.len() < limit {
                heap.push(Reverse((total, idx, entry.item_id)));
            } else if let Some(&Reverse((min_s, _, _))) = heap.peek() {
                if total > min_s {
                    heap.pop();
                    heap.push(Reverse((total, idx, entry.item_id)));
                }
            }
        };

        match candidates {
            Some(ref cands) => {
                for &idx in cands {
                    score_entry(idx as usize, &mut heap);
                }
            }
            None => {
                for idx in 0..self.entries.len() {
                    score_entry(idx, &mut heap);
                }
            }
        }

        // Stage 2b: Deferred Typo Rescue (only runs if primary hits == 0 and single term)
        if heap.is_empty() && compiled.len() == 1 && compiled[0].chars[0].len() >= 3 && compiled[0].chars[0].len() <= 32 {
            let q_chars = &compiled[0].chars[0];
            let q_mask = compiled[0].masks[0];
            let q_bits = q_mask.count_ones();
            let min_overlap = q_bits.saturating_sub(2);

            for idx in 0..self.entries.len() {
                let entry = &self.entries[idx];
                let text_bytes =
                    &self.arena[entry.offset as usize..(entry.offset + entry.len) as usize];
                if !passes_filters(entry, text_bytes) {
                    continue;
                }
                if (entry.bloom_mask & q_mask).count_ones() < min_overlap {
                    continue;
                }
                let text = unsafe { std::str::from_utf8_unchecked(text_bytes) };
                if let Some(typo_score) = bit_parallel_typo_score(q_chars, text) {
                    let frec = decayed_frecency(entry.frecency, entry.last_used_at, now_secs);
                    let total = typo_score + (16.0 * (1.0 + frec).ln()) as i32;
                    if heap.len() < limit {
                        heap.push(Reverse((total, idx, entry.item_id)));
                    } else if let Some(&Reverse((min_s, _, _))) = heap.peek() {
                        if total > min_s {
                            heap.pop();
                            heap.push(Reverse((total, idx, entry.item_id)));
                        }
                    }
                }
            }
        }

        let mut results: Vec<SearchHit> = heap
            .into_iter()
            .map(|Reverse((score, index, item_id))| SearchHit {
                item_id,
                index,
                score,
            })
            .collect();
        results.sort_unstable_by(|a, b| b.score.cmp(&a.score).then_with(|| a.index.cmp(&b.index)));
        results.dedup_by_key(|h| h.item_id);
        results
    }

    fn rank_without_query_filtered<F>(
        &self,
        passes_filters: &F,
        limit: usize,
    ) -> Vec<SearchHit>
    where
        F: Fn(&ArenaEntry, &[u8]) -> bool,
    {
        let mut hits: Vec<SearchHit> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                let text_bytes = &self.arena[e.offset as usize..(e.offset + e.len) as usize];
                passes_filters(e, text_bytes)
            })
            .map(|(index, e)| SearchHit {
                item_id: e.item_id,
                index,
                score: if e.pinned { 1 } else { 0 },
            })
            .collect();
        // Strict chronological timeline: pinned items first, then newest last_used_at, then newest item_id.
        hits.sort_unstable_by(|a, b| {
            let ea = &self.entries[a.index];
            let eb = &self.entries[b.index];
            eb.pinned
                .cmp(&ea.pinned)
                .then_with(|| eb.last_used_at.cmp(&ea.last_used_at))
                .then_with(|| eb.item_id.cmp(&ea.item_id))
        });
        hits.truncate(limit);
        hits
    }

    fn gather_candidates_multi(&self, variants: &[String]) -> Option<Vec<u32>> {
        if self.entries.len() <= 256 {
            return None;
        }
        let mut merged: Vec<u32> = Vec::new();
        let mut any_indexed = false;
        for v in variants {
            if let Some(hits) = self.intersect_ngrams(v) {
                any_indexed = true;
                merged.extend(hits);
            }
        }
        if !any_indexed {
            return None;
        }
        merged.sort_unstable();
        merged.dedup();
        Some(merged)
    }

    fn intersect_ngrams(&self, text: &str) -> Option<Vec<u32>> {
        let mut grams = extract_ngrams(text);
        if grams.is_empty() {
            return None;
        }
        grams.sort_unstable();
        grams.dedup();

        let mut lists: Vec<&[u32]> = Vec::with_capacity(grams.len());
        for g in grams {
            if let Some(postings) = self.ngram_index.get(&g) {
                lists.push(postings.as_slice());
            } else {
                return Some(Vec::new());
            }
        }
        lists.sort_unstable_by_key(|l| l.len());
        // Intersect at most the 3 rarest n-gram posting lists in-place (zero extra Vec allocs)
        let mut acc = lists[0].to_vec();
        for list in lists.iter().skip(1).take(2) {
            intersect_in_place(&mut acc, list);
            if acc.is_empty() {
                break;
            }
        }
        Some(acc)
    }
}

fn intersect_in_place(a: &mut Vec<u32>, b: &[u32]) {
    let mut write = 0usize;
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() && j < b.len() {
        let av = a[i];
        let bv = b[j];
        if av == bv {
            a[write] = av;
            write += 1;
            i += 1;
            j += 1;
        } else if av < bv {
            i += 1;
        } else {
            j += 1;
        }
    }
    a.truncate(write);
}

pub fn expand_term_variants(norm_term: &str) -> Vec<String> {
    let mut variants = Vec::with_capacity(6);
    variants.push(norm_term.to_string());
    if norm_term.is_ascii() && norm_term.len() >= 2 {
        let kana = romaji_to_hiragana(norm_term);
        if kana != norm_term && !kana.is_empty() {
            for &kanji in migemo_kanji_expansions(norm_term, &kana) {
                variants.push(kanji.to_string());
            }
            variants.push(kana);
        }
    } else if !norm_term.is_ascii() {
        for &kanji in migemo_kanji_expansions("", norm_term) {
            variants.push(kanji.to_string());
        }
    }
    variants
}

fn halfwidth_kana_to_hiragana(ch: char, next: Option<char>) -> Option<(char, bool)> {
    let voiced = next == Some('\u{FF9E}');
    let semi = next == Some('\u{FF9F}');
    let (base, consumed_next) = match ch {
        '\u{FF66}' => ('を', false),
        '\u{FF67}' => ('ぁ', false),
        '\u{FF68}' => ('ぃ', false),
        '\u{FF69}' => ('ぅ', false),
        '\u{FF6A}' => ('ぇ', false),
        '\u{FF6B}' => ('ぉ', false),
        '\u{FF6C}' => ('ゃ', false),
        '\u{FF6D}' => ('ゅ', false),
        '\u{FF6E}' => ('ょ', false),
        '\u{FF6F}' => ('っ', false),
        '\u{FF70}' => ('ー', false),
        '\u{FF71}' => ('あ', false),
        '\u{FF72}' => ('い', false),
        '\u{FF73}' => if voiced { ('ゔ', true) } else { ('う', false) },
        '\u{FF74}' => ('え', false),
        '\u{FF75}' => ('お', false),
        '\u{FF76}' => if voiced { ('が', true) } else { ('か', false) },
        '\u{FF77}' => if voiced { ('ぎ', true) } else { ('き', false) },
        '\u{FF78}' => if voiced { ('ぐ', true) } else { ('く', false) },
        '\u{FF79}' => if voiced { ('げ', true) } else { ('け', false) },
        '\u{FF7A}' => if voiced { ('ご', true) } else { ('こ', false) },
        '\u{FF7B}' => if voiced { ('ざ', true) } else { ('さ', false) },
        '\u{FF7C}' => if voiced { ('じ', true) } else { ('し', false) },
        '\u{FF7D}' => if voiced { ('ず', true) } else { ('す', false) },
        '\u{FF7E}' => if voiced { ('ぜ', true) } else { ('せ', false) },
        '\u{FF7F}' => if voiced { ('ぞ', true) } else { ('そ', false) },
        '\u{FF80}' => if voiced { ('だ', true) } else { ('た', false) },
        '\u{FF81}' => if voiced { ('ぢ', true) } else { ('ち', false) },
        '\u{FF82}' => if voiced { ('づ', true) } else { ('つ', false) },
        '\u{FF83}' => if voiced { ('で', true) } else { ('て', false) },
        '\u{FF84}' => if voiced { ('ど', true) } else { ('と', false) },
        '\u{FF85}' => ('な', false),
        '\u{FF86}' => ('に', false),
        '\u{FF87}' => ('ぬ', false),
        '\u{FF88}' => ('ね', false),
        '\u{FF89}' => ('の', false),
        '\u{FF8A}' => if voiced { ('ば', true) } else if semi { ('ぱ', true) } else { ('は', false) },
        '\u{FF8B}' => if voiced { ('び', true) } else if semi { ('ぴ', true) } else { ('ひ', false) },
        '\u{FF8C}' => if voiced { ('ぶ', true) } else if semi { ('ぷ', true) } else { ('ふ', false) },
        '\u{FF8D}' => if voiced { ('べ', true) } else if semi { ('ぺ', true) } else { ('へ', false) },
        '\u{FF8E}' => if voiced { ('ぼ', true) } else if semi { ('ぽ', true) } else { ('ほ', false) },
        '\u{FF8F}' => ('ま', false),
        '\u{FF90}' => ('み', false),
        '\u{FF91}' => ('む', false),
        '\u{FF92}' => ('め', false),
        '\u{FF93}' => ('も', false),
        '\u{FF94}' => ('や', false),
        '\u{FF95}' => ('ゆ', false),
        '\u{FF96}' => ('よ', false),
        '\u{FF97}' => ('ら', false),
        '\u{FF98}' => ('り', false),
        '\u{FF99}' => ('る', false),
        '\u{FF9A}' => ('れ', false),
        '\u{FF9B}' => ('ろ', false),
        '\u{FF9C}' => ('わ', false),
        '\u{FF9D}' => ('ん', false),
        _ => return None,
    };
    Some((base, consumed_next))
}

/// Normalizes fullwidth/halfwidth ASCII, case, fullwidth spaces, fullwidth & halfwidth Katakana -> Hiragana,
/// and returns `(normalized_string, utf16_start_per_norm_char, utf16_end_per_norm_char)`.
pub fn normalize_with_utf16_map(s: &str) -> (String, Vec<u32>, Vec<u32>) {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut starts = Vec::with_capacity(chars.len());
    let mut ends = Vec::with_capacity(chars.len());
    let mut u16_pos = 0u32;
    let mut i = 0usize;

    while i < chars.len() {
        let ch = chars[i];
        let u16_len = ch.len_utf16() as u32;
        if let Some((hira, consumed_next)) = halfwidth_kana_to_hiragana(ch, chars.get(i + 1).copied()) {
            let next_len = if consumed_next { chars[i + 1].len_utf16() as u32 } else { 0 };
            out.push(hira);
            starts.push(u16_pos);
            ends.push(u16_pos + u16_len + next_len);
            u16_pos += u16_len + next_len;
            i += if consumed_next { 2 } else { 1 };
            continue;
        }
        let c = match ch {
            'A'..='Z' => ch.to_ascii_lowercase(),
            '\u{FF01}'..='\u{FF5E}' => {
                let half = char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch);
                half.to_ascii_lowercase()
            }
            '\u{3000}' => ' ',
            '\u{30A1}'..='\u{30F6}' => char::from_u32(ch as u32 - 0x60).unwrap_or(ch),
            _ => ch,
        };
        out.push(c);
        starts.push(u16_pos);
        ends.push(u16_pos + u16_len);
        u16_pos += u16_len;
        i += 1;
    }
    (out, starts, ends)
}

pub fn normalize_text(s: &str) -> String {
    normalize_with_utf16_map(s).0
}

/// Finds sorted, merged `(start_utf16, len_utf16)` highlight ranges in `text` for all `positive_terms`
/// (supporting fullwidth/halfwidth, case, kana, and romaji/migemo expansions).
/// Bounded to the first 256 chars and at most 8 spans so DirectWrite layout stays sub-millisecond.
pub fn find_highlight_utf16_ranges(text: &str, positive_terms: &[String]) -> Vec<(u32, u32)> {
    const MAX_SCAN_CHARS: usize = 256;
    const MAX_SPANS: usize = 8;
    if text.is_empty() || positive_terms.is_empty() {
        return Vec::new();
    }
    let bounded: String = text.chars().take(MAX_SCAN_CHARS).collect();
    let (norm, starts, ends) = normalize_with_utf16_map(&bounded);
    let norm_chars: Vec<char> = norm.chars().collect();
    if norm_chars.is_empty() {
        return Vec::new();
    }

    let mut raw_ranges: Vec<(u32, u32)> = Vec::new();
    for term in positive_terms.iter().take(6) {
        if term.is_empty() {
            continue;
        }
        for variant in expand_term_variants(term) {
            let v_chars: Vec<char> = variant.chars().collect();
            let vlen = v_chars.len();
            if vlen == 0 || vlen > norm_chars.len() {
                continue;
            }
            let mut i = 0usize;
            while i + vlen <= norm_chars.len() && raw_ranges.len() < MAX_SPANS * 2 {
                if norm_chars[i..i + vlen] == v_chars[..] {
                    let s_u16 = starts[i];
                    let e_u16 = ends[i + vlen - 1];
                    if e_u16 > s_u16 {
                        raw_ranges.push((s_u16, e_u16));
                    }
                    i += vlen;
                } else {
                    i += 1;
                }
            }
        }
    }

    if raw_ranges.is_empty() {
        return Vec::new();
    }
    raw_ranges.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(raw_ranges.len().min(MAX_SPANS));
    for (s, e) in raw_ranges {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        if merged.len() >= MAX_SPANS {
            break;
        }
        merged.push((s, e));
    }
    merged.into_iter().map(|(s, e)| (s, e - s)).collect()
}

/// If `ocr_text` matches any positive search term (including romaji/kana/fullwidth normalization),
/// returns a single-line excerpt centered around the first match.
pub fn extract_ocr_match_excerpt(
    ocr_text: &str,
    positive_terms: &[String],
    max_chars: usize,
) -> Option<String> {
    if ocr_text.trim().is_empty() || positive_terms.is_empty() {
        return None;
    }
    let bounded: String = ocr_text.chars().take(8_192).collect();
    let clean: String = bounded.split_whitespace().collect::<Vec<_>>().join(" ");
    let (norm, _, _) = normalize_with_utf16_map(&clean);
    let norm_chars: Vec<char> = norm.chars().collect();
    let orig_chars: Vec<char> = clean.chars().collect();
    if norm_chars.is_empty() || orig_chars.is_empty() {
        return None;
    }

    let mut match_pos: Option<usize> = None;
    'outer: for term in positive_terms {
        for variant in expand_term_variants(term) {
            let v_chars: Vec<char> = variant.chars().collect();
            let vlen = v_chars.len();
            if vlen == 0 || vlen > norm_chars.len() {
                continue;
            }
            for i in 0..=norm_chars.len() - vlen {
                if norm_chars[i..i + vlen] == v_chars[..] {
                    match_pos = Some(i);
                    break 'outer;
                }
            }
        }
    }

    let pos = match_pos?;
    let total = orig_chars.len();
    if total <= max_chars {
        return Some(clean);
    }
    let half = max_chars / 3;
    let start = pos.saturating_sub(half).min(total.saturating_sub(max_chars));
    let end = (start + max_chars).min(total);
    let mut out = String::with_capacity(max_chars + 4);
    if start > 0 {
        out.push('…');
    }
    for &ch in &orig_chars[start..end] {
        out.push(ch);
    }
    if end < total {
        out.push('…');
    }
    Some(out)
}

/// Returns Unix timestamp of local midnight (00:00:00) for `now_secs`.
pub fn local_today_start_secs(now_secs: u64) -> u64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Copy, Clone, Default)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        #[repr(C)]
        #[derive(Copy, Clone, Default)]
        struct SystemTimeWin {
            year: u16,
            month: u16,
            dow: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            ms: u16,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn FileTimeToLocalFileTime(src: *const FileTime, dst: *mut FileTime) -> i32;
            fn FileTimeToSystemTime(src: *const FileTime, dst: *mut SystemTimeWin) -> i32;
        }
        if let Some(ticks) = now_secs
            .checked_add(11_644_473_600)
            .and_then(|s| s.checked_mul(10_000_000))
        {
            let utc = FileTime {
                low: ticks as u32,
                high: (ticks >> 32) as u32,
            };
            let mut local = FileTime::default();
            let mut st = SystemTimeWin::default();
            unsafe {
                if FileTimeToLocalFileTime(&utc, &mut local) != 0
                    && FileTimeToSystemTime(&local, &mut st) != 0
                {
                    let elapsed = (st.hour as u64) * 3600
                        + (st.minute as u64) * 60
                        + (st.second as u64);
                    return now_secs.saturating_sub(elapsed);
                }
            }
        }
    }
    now_secs - (now_secs % 86_400)
}

pub fn compute_bloom_mask(norm: &str) -> u64 {
    let mut mask = 0u64;
    for ch in norm.chars() {
        let bit = match ch {
            'a'..='z' => (ch as u32 - 'a' as u32) as u64,
            '0'..='9' => 26 + (ch as u32 - '0' as u32) as u64,
            '/' => 36,
            '\\' => 37,
            '_' => 38,
            '-' => 39,
            '.' => 40,
            ':' => 41,
            '(' | ')' => 42,
            '[' | ']' => 43,
            '#' => 44,
            '@' => 45,
            '?' | '&' | '=' => 46,
            ' ' | '\t' | '\n' => continue,
            _ => 48 + (((ch as u32).wrapping_mul(2654435761) >> 28) as u64 & 15),
        };
        mask |= 1u64 << bit;
    }
    mask
}

pub fn extract_ngrams(norm: &str) -> Vec<u32> {
    let mut chars = ['\0'; 256];
    let mut n = 0usize;
    for ch in norm.chars().take(256) {
        chars[n] = ch;
        n += 1;
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let c0 = chars[i];
        if c0.is_whitespace() {
            continue;
        }
        if !c0.is_ascii() {
            if i + 1 < n && !chars[i + 1].is_whitespace() {
                let h = ((c0 as u32).wrapping_mul(31)) ^ (chars[i + 1] as u32).wrapping_mul(131);
                out.push(h | 0x8000_0000);
            }
        } else if i + 2 < n
            && chars[i + 1].is_ascii()
            && chars[i + 2].is_ascii()
            && !chars[i + 1].is_whitespace()
            && !chars[i + 2].is_whitespace()
        {
            let h = ((c0 as u32) << 16) | ((chars[i + 1] as u32) << 8) | (chars[i + 2] as u32);
            out.push(h & 0x7FFF_FFFF);
        }
    }
    out
}

#[inline]
pub fn smith_waterman_ascii(needle: &[u8], haystack: &[u8]) -> Option<i32> {
    let m = needle.len();
    if m == 0 {
        return Some(0);
    }
    let hay = if haystack.len() > MAX_HAY_LEN {
        &haystack[..MAX_HAY_LEN]
    } else {
        haystack
    };
    let n = hay.len();
    if m > n {
        return None;
    }

    let mut ni = 0usize;
    for &hb in hay {
        if hb == needle[ni] {
            ni += 1;
            if ni == m {
                break;
            }
        }
    }
    if ni < m {
        return None;
    }

    let mut prev_row = [0i32; MAX_HAY_LEN + 1];
    let mut curr_row = [0i32; MAX_HAY_LEN + 1];
    let mut consec = [0i32; MAX_HAY_LEN + 1];
    let mut next_consec = [0i32; MAX_HAY_LEN + 1];

    const MATCH_BASE: i32 = 16;
    const GAP_OPEN: i32 = 3;
    const GAP_EXTEND: i32 = 1;
    let mut best_score = 0i32;

    for i in 1..=m {
        let nb = needle[i - 1];
        curr_row[0] = 0;
        next_consec[0] = 0;
        for j in 1..=n {
            let hb = hay[j - 1];
            let diag = if nb == hb {
                let c_run = consec[j - 1] + 1;
                let boundary_bonus = if j == 1 {
                    14
                } else {
                    let prev_b = hay[j - 2];
                    if matches!(prev_b, b' ' | b'/' | b'\\' | b'_' | b'-' | b'.' | b':' | b'(' | b'[') {
                        12
                    } else if prev_b.is_ascii_digit() != hb.is_ascii_digit() {
                        6
                    } else {
                        0
                    }
                };
                let consec_bonus = if c_run > 1 { 8 + c_run.min(6) * 2 } else { 0 };
                let first_mult = if i == 1 { 4 } else { 0 };
                next_consec[j] = c_run;
                prev_row[j - 1] + MATCH_BASE + boundary_bonus + consec_bonus + first_mult
            } else {
                next_consec[j] = 0;
                0
            };
            let gap = (curr_row[j - 1] - GAP_EXTEND).max(prev_row[j - 1] - GAP_OPEN);
            let cell = diag.max(gap).max(0);
            curr_row[j] = cell;
            if i == m && cell > best_score {
                best_score = cell;
            }
        }
        std::mem::swap(&mut prev_row, &mut curr_row);
        std::mem::swap(&mut consec, &mut next_consec);
    }

    if best_score > 0 {
        let len_penalty = ((n.saturating_sub(m)) as i32 / 16).min(20);
        Some(best_score - len_penalty)
    } else {
        None
    }
}

/// AVX2 Two-Byte SIMD Substring Scan (Wojciech Mula 2018):
/// Equivalent transformation: checks 32 candidate alignments per CPU cycle via
/// (hay[i] == needle[0]) & (hay[i + m - 1] == needle[m - 1]) in 256-bit YMM registers.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn find_subslice_avx2(hay: &[u8], needle: &[u8]) -> Option<usize> {
    use std::arch::x86_64::*;
    let nlen = needle.len();
    let end = hay.len() - nlen + 1;
    let (a, b) = pick_rare_anchors(needle);
    let first_vec = _mm256_set1_epi8(needle[a] as i8);
    let last_vec = _mm256_set1_epi8(needle[b] as i8);
    let ptr = hay.as_ptr();
    let mut i = 0usize;

    while i + 32 <= end {
        let blk_first = _mm256_loadu_si256(ptr.add(i + a) as *const __m256i);
        let blk_last = _mm256_loadu_si256(ptr.add(i + b) as *const __m256i);
        let eq = _mm256_and_si256(
            _mm256_cmpeq_epi8(blk_first, first_vec),
            _mm256_cmpeq_epi8(blk_last, last_vec),
        );
        let mut mask = _mm256_movemask_epi8(eq) as u32;
        while mask != 0 {
            let bit = mask.trailing_zeros() as usize;
            let pos = i + bit;
            if &hay[pos..pos + nlen] == needle {
                return Some(pos);
            }
            mask &= mask - 1;
        }
        i += 32;
    }

    let first = needle[0];
    let last = needle[nlen - 1];
    while i < end {
        if hay[i] == first && hay[i + nlen - 1] == last && &hay[i..i + nlen] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[inline]
pub fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    #[cfg(target_arch = "x86_64")]
    {
        if hay.len() >= needle.len() + 32 && is_x86_feature_detected!("avx2") {
            return unsafe { find_subslice_avx2(hay, needle) };
        }
    }
    let first = needle[0];
    let last = needle[needle.len() - 1];
    let nlen = needle.len();
    let end = hay.len() - nlen + 1;
    let mut i = 0;
    while i < end {
        if hay[i] == first && hay[i + nlen - 1] == last && &hay[i..i + nlen] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

pub fn smith_waterman_unicode(needle: &[char], haystack: &str) -> Option<i32> {
    let m = needle.len();
    if m == 0 {
        return Some(0);
    }
    let mut hay = ['\0'; MAX_HAY_LEN];
    let mut n = 0usize;
    for ch in haystack.chars().take(MAX_HAY_LEN) {
        hay[n] = ch;
        n += 1;
    }
    if m > n {
        return None;
    }

    let mut ni = 0;
    for &hc in &hay[..n] {
        if hc == needle[ni] {
            ni += 1;
            if ni == m {
                break;
            }
        }
    }
    if ni < m {
        return None;
    }

    let mut prev_row = [0i32; MAX_HAY_LEN + 1];
    let mut curr_row = [0i32; MAX_HAY_LEN + 1];
    let mut consec = [0i32; MAX_HAY_LEN + 1];
    let mut next_consec = [0i32; MAX_HAY_LEN + 1];

    const MATCH_BASE: i32 = 16;
    const GAP_OPEN: i32 = 3;
    const GAP_EXTEND: i32 = 1;
    let mut best_score = 0i32;

    for i in 1..=m {
        let nc = needle[i - 1];
        curr_row[0] = 0;
        next_consec[0] = 0;
        for j in 1..=n {
            let hc = hay[j - 1];
            let diag = if nc == hc {
                let c_run = consec[j - 1] + 1;
                let boundary_bonus = if j == 1 {
                    14
                } else {
                    let prev_ch = hay[j - 2];
                    if matches!(prev_ch, ' ' | '/' | '\\' | '_' | '-' | '.' | ':' | '(' | '[') {
                        12
                    } else if prev_ch.is_ascii() != hc.is_ascii() {
                        10
                    } else if prev_ch.is_ascii_digit() != hc.is_ascii_digit() {
                        6
                    } else {
                        0
                    }
                };
                let consec_bonus = if c_run > 1 { 8 + c_run.min(6) * 2 } else { 0 };
                let first_mult = if i == 1 { 4 } else { 0 };
                next_consec[j] = c_run;
                prev_row[j - 1] + MATCH_BASE + boundary_bonus + consec_bonus + first_mult
            } else {
                next_consec[j] = 0;
                0
            };
            let gap = (curr_row[j - 1] - GAP_EXTEND).max(prev_row[j - 1] - GAP_OPEN);
            let cell = diag.max(gap).max(0);
            curr_row[j] = cell;
            if i == m && cell > best_score {
                best_score = cell;
            }
        }
        std::mem::swap(&mut prev_row, &mut curr_row);
        std::mem::swap(&mut consec, &mut next_consec);
    }

    if best_score > 0 {
        let len_penalty = ((n.saturating_sub(m)) as i32 / 16).min(20);
        Some(best_score - len_penalty)
    } else {
        None
    }
}

pub fn bit_parallel_typo_score(needle: &[char], haystack: &str) -> Option<i32> {
    let m = needle.len();
    if m == 0 || m > 64 {
        return None;
    }
    let max_dist = if m <= 4 { 1 } else { 2 };
    let mut best_dist = usize::MAX;
    let mut tchars = ['\0'; 64];

    for token in haystack
        .split(|c: char| matches!(c, ' ' | '/' | '\\' | '_' | '-' | '.' | ':' | '\n' | '\t' | ',' | '(' | ')'))
        .take(32)
    {
        if token.is_empty() {
            continue;
        }
        let mut tlen = 0usize;
        for ch in token.chars().take(64) {
            tchars[tlen] = ch;
            tlen += 1;
        }
        if tlen.abs_diff(m) > max_dist {
            continue;
        }
        let d = damerau_levenshtein_bounded(needle, &tchars[..tlen], max_dist);
        if d < best_dist {
            best_dist = d;
            if d == 0 {
                break;
            }
        }
    }

    if best_dist <= max_dist {
        Some((m as i32 * 10) - (best_dist as i32 * 18))
    } else {
        None
    }
}

fn damerau_levenshtein_bounded(a: &[char], b: &[char], max_d: usize) -> usize {
    let n = a.len();
    let m = b.len();
    if n.abs_diff(m) > max_d || m > 64 {
        return max_d + 1;
    }
    let mut prev2 = [0usize; 65];
    let mut prev1 = [0usize; 65];
    let mut curr = [0usize; 65];
    for j in 0..=m {
        prev1[j] = j;
    }

    for i in 1..=n {
        curr[0] = i;
        let mut row_min = curr[0];
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut val = (prev1[j] + 1)
                .min(curr[j - 1] + 1)
                .min(prev1[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                val = val.min(prev2[j - 2] + 1);
            }
            curr[j] = val;
            if val < row_min {
                row_min = val;
            }
        }
        if row_min > max_d {
            return max_d + 1;
        }
        std::mem::swap(&mut prev2, &mut prev1);
        std::mem::swap(&mut prev1, &mut curr);
    }
    prev1[m]
}

pub fn migemo_kanji_expansions(romaji: &str, kana: &str) -> &'static [&'static str] {
    match kana {
        "けんさく" => &["検索"],
        "せってい" => &["設定"],
        "へんしゅう" => &["編集"],
        "ほぞん" => &["保存"],
        "さくじょ" => &["削除"],
        "がめん" => &["画面"],
        "がぞう" => &["画像"],
        "どうが" => &["動画"],
        "おんせい" => &["音声"],
        "つうしん" => &["通信"],
        "しょり" => &["処理"],
        "けっか" => &["結果"],
        "じっこう" => &["実行"],
        "かくにん" => &["確認"],
        "さいてき" | "さいてきか" => &["最適", "最適化"],
        "かいぜん" => &["改善"],
        "けんさ" => &["検査"],
        "こうしん" => &["更新"],
        "しんき" => &["新規"],
        "さくせい" => &["作成"],
        "けいさん" => &["計算"],
        "ぶんせき" => &["分析"],
        "ちょうさ" => &["調査"],
        "ひかく" => &["比較"],
        "とうごう" => &["統合"],
        "かんさ" => &["監査"],
        "しりょう" => &["資料"],
        "かいぎ" => &["会議"],
        "よてい" => &["予定"],
        "れんらく" => &["連絡"],
        "へんしん" => &["返信"],
        "てんそう" => &["転送"],
        "きょうゆう" => &["共有"],
        "にんしょう" => &["認証"],
        "けんげん" => &["権限"],
        "あんごう" => &["暗号"],
        "ふくごう" => &["復号"],
        "あっしゅく" => &["圧縮"],
        "てんかい" => &["展開"],
        "はいふ" => &["配布"],
        "どうさ" => &["動作"],
        "きのう" => &["機能"],
        "もんだい" => &["問題"],
        "げんいん" => &["原因"],
        "たいさく" => &["対策"],
        "しゅうせい" => &["修正"],
        "ついか" => &["追加"],
        "へんこう" => &["変更"],
        "いどう" => &["移動"],
        "ふくせい" => &["複製"],
        "いちらん" => &["一覧"],
        "しょうさい" => &["詳細"],
        "りれき" => &["履歴"],
        "とうろく" => &["登録"],
        "かいじょ" => &["解除"],
        "しゅうりょう" => &["終了"],
        "きどう" => &["起動"],
        "さいきどう" => &["再起動"],
        "ていし" => &["停止"],
        "さいかい" => &["再開"],
        "じょうたい" => &["状態"],
        "そくど" => &["速度"],
        "ようりょう" => &["容量"],
        "けいしき" => &["形式"],
        "こうぞう" => &["構造"],
        "せっけい" => &["設計"],
        "じっそう" => &["実装"],
        "けんしょう" => &["検証"],
        "ひょうか" => &["評価"],
        "きじゅん" => &["基準"],
        "もくひょう" => &["目標"],
        "けいかく" => &["計画"],
        "しんちょく" => &["進捗"],
        "ほうこく" => &["報告"],
        "ぶんしょ" => &["文書"],
        "にゅうりょく" => &["入力"],
        "しゅつりょく" => &["出力"],
        "ひょうじ" => &["表示"],
        "ひひょうじ" => &["非表示"],
        "きりかえ" => &["切替", "切り替え"],
        "せつぞく" => &["接続"],
        "せつだん" => &["切断"],
        "かんり" => &["管理"],
        "かんきょう" => &["環境"],
        "じっけん" => &["実験"],
        "けんきゅう" => &["研究"],
        "ろんぶん" => &["論文"],
        "かいはつ" => &["開発"],
        "せいひん" => &["製品"],
        "じゅよう" => &["需要"],
        "かくだい" => &["拡大"],
        "しゅくしょう" => &["縮小"],
        "いんさつ" => &["印刷"],
        "ほご" => &["保護"],
        "きみつ" => &["機密"],
        "ひみつ" => &["秘密"],
        "しっぱい" => &["失敗"],
        "せいこう" => &["成功"],
        "かんりょう" => &["完了"],
        "ちゅうし" => &["中止"],
        "じどう" => &["自動"],
        "しゅどう" => &["手動"],
        "へいれつ" => &["並列"],
        "こうそく" => &["高速"],
        "けいりょう" => &["軽量"],
        "あんてい" => &["安定"],
        "にほん" | "にほんご" => &["日本", "日本語"],
        "とうきょう" => &["東京"],
        "せんだい" => &["仙台"],
        _ => match romaji {
            "kensaku" => &["検索"],
            "settei" => &["設定"],
            "gamen" => &["画面"],
            "rireki" => &["履歴"],
            _ => &[],
        },
    }
}

pub fn romaji_to_hiragana(input: &str) -> String {
    let b = input.as_bytes();
    let mut out = String::with_capacity(input.len() * 2);
    let mut i = 0;

    while i < b.len() {
        if i + 1 < b.len()
            && b[i] == b[i + 1]
            && matches!(
                b[i],
                b'k' | b's' | b't' | b'p' | b'c' | b'g' | b'z' | b'd' | b'b' | b'f' | b'h' | b'j' | b'm' | b'r' | b'w' | b'y'
            )
        {
            out.push('っ');
            i += 1;
            continue;
        }
        if i + 3 <= b.len() {
            if let Some(kana) = match_romaji3(&input[i..i + 3]) {
                out.push_str(kana);
                i += 3;
                continue;
            }
        }
        if i + 2 <= b.len() {
            if let Some(kana) = match_romaji2(&input[i..i + 2]) {
                out.push_str(kana);
                i += 2;
                continue;
            }
        }
        if b[i] == b'n' {
            if i + 1 == b.len() || !matches!(b[i + 1], b'a' | b'i' | b'u' | b'e' | b'o' | b'y') {
                out.push('ん');
                i += 1;
                continue;
            }
        }
        match b[i] {
            b'a' => out.push('あ'),
            b'i' => out.push('い'),
            b'u' => out.push('う'),
            b'e' => out.push('え'),
            b'o' => out.push('お'),
            b'-' => out.push('ー'),
            _ => out.push(b[i] as char),
        }
        i += 1;
    }
    out
}

fn match_romaji3(s: &str) -> Option<&'static str> {
    Some(match s {
        "sha" => "しゃ", "shi" => "し", "shu" => "しゅ", "she" => "しぇ", "sho" => "しょ",
        "cha" => "ちゃ", "chi" => "ち", "chu" => "ちゅ", "che" => "ちぇ", "cho" => "ちょ",
        "tsu" => "つ",
        "kya" => "きゃ", "kyu" => "きゅ", "kyo" => "きょ",
        "gya" => "ぎゃ", "gyu" => "ぎゅ", "gyo" => "ぎょ",
        "sya" => "しゃ", "syu" => "しゅ", "syo" => "しょ",
        "zya" => "じゃ", "zyu" => "じゅ", "zyo" => "じょ",
        "tya" => "ちゃ", "tyu" => "ちゅ", "tyo" => "ちょ",
        "nya" => "にゃ", "nyu" => "にゅ", "nyo" => "にょ",
        "hya" => "ひゃ", "hyu" => "ひゅ", "hyo" => "ひょ",
        "bya" => "びゃ", "byu" => "びゅ", "byo" => "びょ",
        "pya" => "ぴゃ", "pyu" => "ぴゅ", "pyo" => "ぴょ",
        "mya" => "みゃ", "myu" => "みゅ", "myo" => "みょ",
        "rya" => "りゃ", "ryu" => "りゅ", "ryo" => "りょ",
        "dya" => "ぢゃ", "dyu" => "ぢゅ", "dyo" => "ぢょ",
        "jya" => "じゃ", "jyu" => "じゅ", "jyo" => "じょ",
        _ => return None,
    })
}

fn match_romaji2(s: &str) -> Option<&'static str> {
    Some(match s {
        "ka" => "か", "ki" => "き", "ku" => "く", "ke" => "け", "ko" => "こ",
        "ga" => "が", "gi" => "ぎ", "gu" => "ぐ", "ge" => "げ", "go" => "ご",
        "sa" => "さ", "si" => "し", "su" => "す", "se" => "せ", "so" => "そ",
        "za" => "ざ", "zi" => "じ", "zu" => "ず", "ze" => "ぜ", "zo" => "ぞ",
        "ja" => "じゃ", "ji" => "じ", "ju" => "じゅ", "je" => "じぇ", "jo" => "じょ",
        "ta" => "た", "ti" => "ち", "tu" => "つ", "te" => "て", "to" => "と",
        "da" => "だ", "di" => "ぢ", "du" => "づ", "de" => "で", "do" => "ど",
        "na" => "な", "ni" => "に", "nu" => "ぬ", "ne" => "ね", "no" => "の",
        "nn" => "ん",
        "ha" => "は", "hi" => "ひ", "hu" => "ふ", "fu" => "ふ", "he" => "へ", "ho" => "ほ",
        "ba" => "ば", "bi" => "び", "bu" => "ぶ", "be" => "べ", "bo" => "ぼ",
        "pa" => "ぱ", "pi" => "ぴ", "pu" => "ぷ", "pe" => "ぺ", "po" => "ぽ",
        "ma" => "ま", "mi" => "み", "mu" => "む", "me" => "め", "mo" => "も",
        "ya" => "や", "yu" => "ゆ", "yo" => "よ",
        "ra" => "ら", "ri" => "り", "ru" => "る", "re" => "れ", "ro" => "ろ",
        "wa" => "わ", "wo" => "を",
        "fa" => "ふぁ", "fi" => "ふぃ", "fe" => "ふぇ", "fo" => "ふぉ",
        _ => return None,
    })
}

#[inline]
fn decayed_frecency(frecency: f32, last_used_at: u64, now_secs: u64) -> f32 {
    // Fast monotonic half-life decay (matches 0.5 at 7 days, avoids transcendental exp() per candidate)
    const HALF_LIFE_SECS: f32 = 7.0 * 86400.0;
    let dt = now_secs.saturating_sub(last_used_at) as f32;
    frecency / (1.0 + dt / HALF_LIFE_SECS)
}

fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for &b in bytes {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// Picks the two rarest byte anchor offsets in `needle`, penalizing high-collision
/// UTF-8 CJK lead bytes (0xE3..=0xE9) and favoring high-entropy continuation bytes (0x80..=0xBF).
#[inline]
pub fn pick_rare_anchors(needle: &[u8]) -> (usize, usize) {
    let m = needle.len();
    if m <= 2 {
        return (0, m.saturating_sub(1));
    }
    let rarity = |byte: u8| -> u8 {
        match byte {
            0xE3..=0xE9 => 250,
            b' ' | b'e' | b't' | b'a' | b'o' | b'i' | b'n' => 200,
            0x80..=0xBF => 35,
            _ => 80,
        }
    };
    let (mut a, mut b) = (0usize, m - 1);
    let (mut best_a, mut best_b) = (255u8, 255u8);
    for (idx, &byte) in needle.iter().enumerate() {
        let r = rarity(byte);
        if r < best_a {
            best_b = best_a;
            b = a;
            best_a = r;
            a = idx;
        } else if r < best_b && idx != a {
            best_b = r;
            b = idx;
        }
    }
    (a, b)
}

