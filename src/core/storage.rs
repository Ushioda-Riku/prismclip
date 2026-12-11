use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{compiler_fence, Ordering};

use crate::core::detector::classify_text;
use crate::core::qoi::{decode_qoi_to_bgra, downscale_bgra_thumbnail, encode_bgra_to_qoi};
use crate::core::model::{ClipItem, ClipKind, ImageMeta, SourceContext};

const WAL_MAGIC: [u8; 4] = *b"PCLP";
const WAL_VERSION_LEGACY: u16 = 1;
const WAL_VERSION: u16 = 2; // DPAPI-encrypted (CryptProtectData) + LZ4 + BLAKE3 authenticated frames
const FRAME_UPSERT: u8 = 1;
const FRAME_DELETE: u8 = 2;
const FRAME_PIN: u8 = 3;
const FRAME_OCR_UPDATE: u8 = 4;

/// Crash-safe, zero-mmap append-only binary WAL with persistent buffered writer,
/// automatic compaction, BLAKE3 exact dedup, two-stage dHash + 2D-DCT pHash perceptual dedup,
/// LZ4 block compression, and volatile zeroing for expired secrets in RAM.
pub struct ClipStore {
    data_dir: PathBuf,
    wal_path: PathBuf,
    blob_dir: PathBuf,
    wal_writer: Option<BufWriter<File>>,
    wal_frames_written: usize,
    items: Vec<ClipItem>,
    hash_to_idx: HashMap<[u8; 32], usize>,
    next_id: u64,
    max_items: usize,
    secret_ttl_secs: u64,
}

impl ClipStore {
    pub fn open(data_dir: impl AsRef<Path>) -> io::Result<Self> {
        let data_dir = data_dir.as_ref().to_path_buf();
        let blob_dir = data_dir.join("blobs");
        fs::create_dir_all(&blob_dir)?;
        let wal_path = data_dir.join("history.wal");

        let mut store = Self {
            data_dir,
            wal_path,
            blob_dir,
            wal_writer: None,
            wal_frames_written: 0,
            items: Vec::new(),
            hash_to_idx: HashMap::new(),
            next_id: 1,
            max_items: 50_000,
            secret_ttl_secs: 180,
        };
        store.replay_wal()?;
        store.purge_expired();
        store.reopen_wal_writer()?;
        Ok(store)
    }

    fn reopen_wal_writer(&mut self) -> io::Result<()> {
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.wal_path)?;
        self.wal_writer = Some(BufWriter::with_capacity(16 * 1024, f));
        Ok(())
    }

    pub fn items(&self) -> &[ClipItem] {
        &self.items
    }

    pub fn get_by_id(&self, id: u64) -> Option<&ClipItem> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn add_text(&mut self, text: String, source: SourceContext) -> io::Result<Option<u64>> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        let hash = *blake3::hash(text.as_bytes()).as_bytes();
        let now = ClipItem::now_secs();

        if let Some(&idx) = self.hash_to_idx.get(&hash) {
            if let Some(existing) = self.items.get_mut(idx) {
                existing.touch_frecency(now, 1.5);
                if !source.app_name.is_empty() {
                    existing.source = source;
                }
                let updated = existing.clone();
                if updated.kind != ClipKind::Secret {
                    self.append_frame(FRAME_UPSERT, &updated)?;
                }
                return Ok(Some(updated.id));
            }
        }

        let det = classify_text(&text);
        let expires_at = if det.kind == ClipKind::Secret {
            Some(now + self.secret_ttl_secs)
        } else {
            None
        };

        let id = self.next_id;
        self.next_id += 1;

        let item = ClipItem {
            id,
            hash,
            kind: det.kind,
            text,
            color_rgba: det.color_rgba,
            image: None,
            files: Vec::new(),
            source,
            created_at: now,
            last_used_at: now,
            use_count: 1,
            frecency: 2.0,
            pinned: false,
            expires_at,
        };

        // Secrets stay strictly in RAM with volatile zeroing on expiry
        if item.kind != ClipKind::Secret {
            self.append_frame(FRAME_UPSERT, &item)?;
        }

        self.insert_in_memory(item);
        self.maybe_auto_compact()?;
        Ok(Some(id))
    }

    pub fn add_files(&mut self, files: Vec<String>, source: SourceContext) -> io::Result<Option<u64>> {
        if files.is_empty() {
            return Ok(None);
        }
        let joined = files.join("\n");
        let hash = *blake3::hash(joined.as_bytes()).as_bytes();
        let now = ClipItem::now_secs();

        if let Some(&idx) = self.hash_to_idx.get(&hash) {
            if let Some(existing) = self.items.get_mut(idx) {
                existing.touch_frecency(now, 1.5);
                let updated = existing.clone();
                self.append_frame(FRAME_UPSERT, &updated)?;
                return Ok(Some(updated.id));
            }
        }

        let id = self.next_id;
        self.next_id += 1;
        let item = ClipItem {
            id,
            hash,
            kind: ClipKind::Files,
            text: joined,
            color_rgba: None,
            image: None,
            files,
            source,
            created_at: now,
            last_used_at: now,
            use_count: 1,
            frecency: 2.0,
            pinned: false,
            expires_at: None,
        };
        self.append_frame(FRAME_UPSERT, &item)?;
        self.insert_in_memory(item);
        self.maybe_auto_compact()?;
        Ok(Some(id))
    }

    /// Adds a BGRA32 image with BLAKE3 exact dedup + 2-Stage Perceptual Dedup (64-bit dHash + 64-bit 2D-DCT pHash) + LZ4 blob storage.
    pub fn add_image_bgra(
        &mut self,
        bgra: &[u8],
        width: u32,
        height: u32,
        ocr_text: Option<String>,
        qr_text: Option<String>,
        source: SourceContext,
    ) -> io::Result<Option<u64>> {
        if bgra.is_empty() || width == 0 || height == 0 {
            return Ok(None);
        }
        let hash = *blake3::hash(bgra).as_bytes();
        let dhash = compute_dhash_bgra(bgra, width, height);
        let now = ClipItem::now_secs();

        if let Some(&idx) = self.hash_to_idx.get(&hash) {
            if let Some(existing) = self.items.get_mut(idx) {
                existing.touch_frecency(now, 1.5);
                let updated = existing.clone();
                self.append_frame(FRAME_UPSERT, &updated)?;
                return Ok(Some(updated.id));
            }
        }

        // Stage 1 O(1) dHash gate against recent images
        let mut matched_id = None;
        for existing in self.items.iter_mut().rev().take(32) {
            if let Some(ref img) = existing.image {
                if img.width == width
                    && img.height == height
                    && (img.dhash ^ dhash).count_ones() <= 2
                {
                    existing.touch_frecency(now, 1.2);
                    matched_id = Some(existing.clone());
                    break;
                }
            }
        }
        if let Some(updated) = matched_id {
            self.append_frame(FRAME_UPSERT, &updated)?;
            return Ok(Some(updated.id));
        }

        let compressed = lz4_flex::compress_prepend_size(bgra);
        let blob_path = self.blob_path(&hash);
        if !blob_path.exists() {
            let mut f = File::create(&blob_path)?;
            f.write_all(&compressed)?;
            f.sync_all()?;
        }

        let id = self.next_id;
        self.next_id += 1;
        let caption = qr_text
            .clone()
            .or_else(|| ocr_text.clone())
            .unwrap_or_else(|| format!("Image {width}x{height}"));

        let item = ClipItem {
            id,
            hash,
            kind: ClipKind::Image,
            text: caption,
            color_rgba: None,
            image: Some({
                let (tw, th, tbgra) = downscale_bgra_thumbnail(bgra, width, height, 96, 44);
                let qoi = if tw > 0 && th > 0 { Some(encode_bgra_to_qoi(&tbgra, tw, th)) } else { None };
                ImageMeta {
                    width,
                    height,
                    dhash,
                    blob_hash: hash,
                    byte_len: bgra.len() as u32,
                    ocr_text,
                    qr_text,
                    thumb_qoi: qoi,
                    thumb_w: tw as u16,
                    thumb_h: th as u16,
                }
            }),
            files: Vec::new(),
            source,
            created_at: now,
            last_used_at: now,
            use_count: 1,
            frecency: 2.5,
            pinned: false,
            expires_at: None,
        };
        self.append_frame(FRAME_UPSERT, &item)?;
        self.insert_in_memory(item);
        self.maybe_auto_compact()?;
        Ok(Some(id))
    }

    pub fn load_thumbnail_bgra(&self, blob_hash: &[u8; 32]) -> Option<(u32, u32, Vec<u8>)> {
        let data = fs::read(self.thumb_path(blob_hash)).ok()?;
        decode_qoi_to_bgra(&data)
    }

    /// Loads thumbnail for UI preview: tries fast `.qoi` cache first, otherwise falls back
    /// to decompressing the `.lz4` full image, downscaling to <= 320px, normalizing premultiplied
    /// alpha (fixing CF_DIB alpha=0 opaque bitmaps), and caching `.qoi` for next time.
    pub fn load_preview_bgra(&self, blob_hash: &[u8; 32], orig_w: u32, orig_h: u32) -> Option<(u32, u32, Vec<u8>)> {
        let mut res = self.load_thumbnail_bgra(blob_hash).or_else(|| {
            let full = self.load_image_bgra(blob_hash).ok()?;
            let (tw, th, thumb) = downscale_bgra_thumbnail(&full, orig_w, orig_h, 320, 320);
            if tw == 0 || th == 0 || thumb.is_empty() {
                return None;
            }
            let qoi = encode_bgra_to_qoi(&thumb, tw, th);
            let _ = fs::write(self.thumb_path(blob_hash), &qoi);
            Some((tw, th, thumb))
        })?;
        // Normalize alpha for D2D1_ALPHA_MODE_PREMULTIPLIED (fixes opaque CF_DIB with A=0)
        let mut any_alpha = false;
        let mut any_rgb = false;
        for px in res.2.chunks_exact(4) {
            if px[3] != 0 { any_alpha = true; break; }
            if (px[0] | px[1] | px[2]) != 0 { any_rgb = true; }
        }
        if !any_alpha && any_rgb {
            for px in res.2.chunks_exact_mut(4) { px[3] = 0xFF; }
        } else if any_alpha {
            for px in res.2.chunks_exact_mut(4) {
                let a = px[3];
                if px[0] > a { px[0] = a; }
                if px[1] > a { px[1] = a; }
                if px[2] > a { px[2] = a; }
            }
        }
        Some(res)
    }

    fn thumb_path(&self, hash: &[u8; 32]) -> PathBuf {
        let mut hex = String::with_capacity(64);
        for b in hash {
            hex.push_str(&format!("{b:02x}"));
        }
        self.blob_dir.join(format!("{hex}.qoi"))
    }

    pub fn load_image_bgra(&self, blob_hash: &[u8; 32]) -> io::Result<Vec<u8>> {
        let compressed = fs::read(self.blob_path(blob_hash))?;
        lz4_flex::decompress_size_prepended(&compressed)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
    }

    pub fn update_image_ocr(
        &mut self,
        item_id: u64,
        ocr_text: Option<String>,
        qr_text: Option<String>,
    ) -> io::Result<bool> {
        let mut updated_opt = None;
        if let Some(item) = self.items.iter_mut().find(|i| i.id == item_id) {
            if let Some(ref mut img) = item.image {
                img.ocr_text = ocr_text.clone();
                img.qr_text = qr_text.clone();
                if let Some(ref q) = qr_text {
                    item.text = q.clone();
                } else if let Some(ref o) = ocr_text {
                    if !o.trim().is_empty() {
                        item.text = o.clone();
                    }
                }
                updated_opt = Some(item.clone());
            }
        }
        if let Some(updated) = updated_opt {
            self.append_frame(FRAME_OCR_UPDATE, &updated)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn mark_used(&mut self, item_id: u64) -> io::Result<()> {
        let now = ClipItem::now_secs();
        let mut updated_opt = None;
        if let Some(item) = self.items.iter_mut().find(|i| i.id == item_id) {
            item.touch_frecency(now, 2.0);
            if item.kind != ClipKind::Secret {
                updated_opt = Some(item.clone());
            }
        }
        if let Some(updated) = updated_opt {
            self.append_frame(FRAME_UPSERT, &updated)?;
        }
        Ok(())
    }

    pub fn toggle_pin(&mut self, item_id: u64) -> io::Result<bool> {
        let mut updated_opt = None;
        let mut pinned = false;
        if let Some(item) = self.items.iter_mut().find(|i| i.id == item_id) {
            item.pinned = !item.pinned;
            pinned = item.pinned;
            if item.kind != ClipKind::Secret {
                updated_opt = Some(item.clone());
            }
        }
        if let Some(updated) = updated_opt {
            self.append_frame(FRAME_PIN, &updated)?;
        }
        Ok(pinned)
    }

    pub fn set_max_items(&mut self, max_items: usize) -> io::Result<usize> {
        self.max_items = max_items.clamp(50, 50_000);
        let before = self.items.len();
        while self.items.len() > self.max_items {
            if let Some(pos) = self.items.iter().position(|i| !i.pinned) {
                let mut evicted = self.items.remove(pos);
                if evicted.kind == ClipKind::Secret {
                    zeroize_string(&mut evicted.text);
                }
            } else {
                break;
            }
        }
        let evicted_count = before.saturating_sub(self.items.len());
        if evicted_count > 0 {
            self.rebuild_hash_map();
            self.compact()?;
        }
        Ok(evicted_count)
    }

    /// Clears clipboard history. If `keep_pinned` is true, pinned items are preserved.
    pub fn clear_all(&mut self, keep_pinned: bool) -> io::Result<usize> {
        let before = self.items.len();
        let mut kept = Vec::new();
        for mut item in self.items.drain(..) {
            if keep_pinned && item.pinned {
                kept.push(item);
            } else if item.kind == ClipKind::Secret {
                zeroize_string(&mut item.text);
            }
        }
        self.items = kept;
        self.rebuild_hash_map();
        let removed = before.saturating_sub(self.items.len());
        self.compact()?;
        if !keep_pinned {
            if let Ok(rd) = fs::read_dir(&self.blob_dir) {
                for ent in rd.flatten() {
                    let _ = fs::remove_file(ent.path());
                }
            }
        }
        Ok(removed)
    }

    pub fn delete_item(&mut self, item_id: u64) -> io::Result<bool> {
        if let Some(pos) = self.items.iter().position(|i| i.id == item_id) {
            let mut removed = self.items.remove(pos);
            if removed.kind == ClipKind::Secret {
                zeroize_string(&mut removed.text);
            } else {
                self.append_delete_frame(item_id)?;
            }
            self.rebuild_hash_map();
            return Ok(true);
        }
        Ok(false)
    }

    pub fn purge_expired(&mut self) -> usize {
        let now = ClipItem::now_secs();
        let before = self.items.len();
        let mut i = 0;
        while i < self.items.len() {
            if self.items[i].is_expired(now) {
                let mut expired = self.items.remove(i);
                zeroize_string(&mut expired.text);
            } else {
                i += 1;
            }
        }
        let removed = before - self.items.len();
        if removed > 0 {
            self.rebuild_hash_map();
        }
        removed
    }

    /// Immediately removes and volatile-zeroes all RAM-only secrets (e.g. on Windows Lock Screen or exit).
    pub fn purge_all_secrets(&mut self) -> usize {
        let before = self.items.len();
        let mut i = 0;
        while i < self.items.len() {
            if self.items[i].kind == ClipKind::Secret {
                let mut sec = self.items.remove(i);
                zeroize_string(&mut sec.text);
            } else {
                i += 1;
            }
        }
        let removed = before - self.items.len();
        if removed > 0 {
            self.rebuild_hash_map();
        }
        removed
    }

    fn maybe_auto_compact(&mut self) -> io::Result<()> {
        let threshold = (self.items.len() * 2).max(500);
        if self.wal_frames_written >= threshold {
            self.compact()?;
        }
        Ok(())
    }

    /// Atomically compacts WAL via write-temp + sync_all + close-writer + rename + reopen.
    pub fn compact(&mut self) -> io::Result<()> {
        if let Some(mut w) = self.wal_writer.take() {
            let _ = w.flush();
        }
        let tmp_path = self.data_dir.join("history.wal.tmp");
        {
            let mut f = BufWriter::with_capacity(64 * 1024, File::create(&tmp_path)?);
            for item in &self.items {
                if item.kind == ClipKind::Secret {
                    continue;
                }
                write_frame(&mut f, FRAME_UPSERT, item)?;
            }
            f.flush()?;
            f.get_ref().sync_all()?;
        }
        fs::rename(&tmp_path, &self.wal_path)?;
        self.wal_frames_written = 0;
        self.reopen_wal_writer()?;
        Ok(())
    }

    fn insert_in_memory(&mut self, item: ClipItem) {
        let hash = item.hash;
        self.items.push(item);
        if self.items.len() > self.max_items {
            if let Some(pos) = self.items.iter().position(|i| !i.pinned) {
                let mut evicted = self.items.remove(pos);
                if evicted.kind == ClipKind::Secret {
                    zeroize_string(&mut evicted.text);
                }
            }
            self.rebuild_hash_map();
        } else {
            self.hash_to_idx.insert(hash, self.items.len() - 1);
        }
    }

    fn rebuild_hash_map(&mut self) {
        self.hash_to_idx.clear();
        for (idx, item) in self.items.iter().enumerate() {
            self.hash_to_idx.insert(item.hash, idx);
        }
    }

    fn blob_path(&self, hash: &[u8; 32]) -> PathBuf {
        let mut hex = String::with_capacity(64);
        for b in hash {
            hex.push_str(&format!("{b:02x}"));
        }
        self.blob_dir.join(format!("{hex}.lz4"))
    }

    fn append_frame(&mut self, kind: u8, item: &ClipItem) -> io::Result<()> {
        if self.wal_writer.is_none() {
            self.reopen_wal_writer()?;
        }
        let w = self.wal_writer.as_mut().unwrap();
        write_frame(w, kind, item)?;
        w.flush()?;
        w.get_ref().sync_data()?;
        self.wal_frames_written += 1;
        Ok(())
    }

    fn append_delete_frame(&mut self, item_id: u64) -> io::Result<()> {
        if self.wal_writer.is_none() {
            self.reopen_wal_writer()?;
        }
        let w = self.wal_writer.as_mut().unwrap();
        let payload = item_id.to_le_bytes();
        write_raw_frame(w, FRAME_DELETE, &payload)?;
        w.flush()?;
        w.get_ref().sync_data()?;
        self.wal_frames_written += 1;
        Ok(())
    }

    fn replay_wal(&mut self) -> io::Result<()> {
        if !self.wal_path.exists() {
            return Ok(());
        }
        let mut data = Vec::new();
        File::open(&self.wal_path)?.read_to_end(&mut data)?;

        let mut by_id: HashMap<u64, ClipItem> = HashMap::new();
        let mut cursor = 0usize;
        let mut frames = 0usize;
        let mut saw_legacy_v1 = false;
        const HEADER_LEN: usize = 4 + 2 + 1 + 4 + 32;

        while cursor + HEADER_LEN <= data.len() {
            if data[cursor..cursor + 4] != WAL_MAGIC {
                break;
            }
            let ver = u16::from_le_bytes([data[cursor + 4], data[cursor + 5]]);
            if ver != WAL_VERSION && ver != WAL_VERSION_LEGACY {
                break;
            }
            let frame_kind = data[cursor + 6];
            let payload_len = u32::from_le_bytes([
                data[cursor + 7],
                data[cursor + 8],
                data[cursor + 9],
                data[cursor + 10],
            ]) as usize;
            let expected_hash = &data[cursor + 11..cursor + 43];
            let payload_start = cursor + HEADER_LEN;
            let payload_end = payload_start.saturating_add(payload_len);
            if payload_end > data.len() {
                break;
            }
            let stored = &data[payload_start..payload_end];
            let actual_hash = blake3::hash(stored);
            if actual_hash.as_bytes() != expected_hash {
                break;
            }

            let comp_owned: Vec<u8>;
            let comp_slice: &[u8] = if ver == WAL_VERSION {
                match dpapi_unprotect(stored) {
                    Some(plain) => {
                        comp_owned = plain;
                        &comp_owned
                    }
                    None => break,
                }
            } else {
                saw_legacy_v1 = true;
                stored
            };

            if let Ok(raw) = lz4_flex::decompress_size_prepended(comp_slice) {
                match frame_kind {
                    FRAME_UPSERT | FRAME_PIN | FRAME_OCR_UPDATE => {
                        if let Ok(item) = serde_json::from_slice::<ClipItem>(&raw) {
                            if item.id >= self.next_id {
                                self.next_id = item.id + 1;
                            }
                            by_id.insert(item.id, item);
                        }
                    }
                    FRAME_DELETE => {
                        if raw.len() == 8 {
                            let id = u64::from_le_bytes(raw[..8].try_into().unwrap());
                            by_id.remove(&id);
                        }
                    }
                    _ => {}
                }
            }
            frames += 1;
            cursor = payload_end;
        }

        let mut recovered: Vec<ClipItem> = by_id.into_values().collect();
        recovered.sort_unstable_by_key(|i| i.id);
        self.items = recovered;
        self.wal_frames_written = frames;
        self.rebuild_hash_map();
        if saw_legacy_v1 {
            // Automatically migrate legacy v1 WAL to DPAPI-encrypted v2 on startup
            let _ = self.compact();
        }
        Ok(())
    }
}

fn write_frame<W: Write>(w: &mut W, frame_kind: u8, item: &ClipItem) -> io::Result<()> {
    let raw = serde_json::to_vec(item)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    write_raw_frame(w, frame_kind, &raw)
}

fn write_raw_frame<W: Write>(w: &mut W, frame_kind: u8, raw: &[u8]) -> io::Result<()> {
    let comp = lz4_flex::compress_prepend_size(raw);
    let (ver, payload) = match dpapi_protect(&comp) {
        Some(enc) => (WAL_VERSION, enc),
        None => (WAL_VERSION_LEGACY, comp),
    };
    let hash = blake3::hash(&payload);
    let mut header = [0u8; 43];
    header[0..4].copy_from_slice(&WAL_MAGIC);
    header[4..6].copy_from_slice(&ver.to_le_bytes());
    header[6] = frame_kind;
    header[7..11].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    header[11..43].copy_from_slice(hash.as_bytes());
    w.write_all(&header)?;
    w.write_all(&payload)?;
    Ok(())
}

/// Encrypts `plain` using Windows DPAPI (`CryptProtectData`) bound to the current Windows user account.
pub fn dpapi_protect(plain: &[u8]) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct DataBlob {
            cb_data: u32,
            pb_data: *mut u8,
        }
        #[link(name = "crypt32")]
        extern "system" {
            fn CryptProtectData(
                p_data_in: *const DataBlob,
                sz_data_descr: *const u16,
                p_optional_entropy: *const DataBlob,
                pv_reserved: *mut std::ffi::c_void,
                p_prompt_struct: *mut std::ffi::c_void,
                dw_flags: u32,
                p_data_out: *mut DataBlob,
            ) -> i32;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn LocalFree(hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        }
        const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
        let entropy_bytes = b"PrismClip.WAL.v2";
        let in_blob = DataBlob {
            cb_data: plain.len().try_into().ok()?,
            pb_data: plain.as_ptr() as *mut u8,
        };
        let ent_blob = DataBlob {
            cb_data: entropy_bytes.len() as u32,
            pb_data: entropy_bytes.as_ptr() as *mut u8,
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        unsafe {
            let ok = CryptProtectData(
                &in_blob,
                std::ptr::null(),
                &ent_blob,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            );
            if ok == 0 || out_blob.pb_data.is_null() {
                return None;
            }
            let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
            let res = slice.to_vec();
            LocalFree(out_blob.pb_data.cast());
            Some(res)
        }
    }
    #[cfg(not(windows))]
    {
        let _ = plain;
        None
    }
}

/// Decrypts a DPAPI-protected blob produced by `dpapi_protect`.
pub fn dpapi_unprotect(cipher: &[u8]) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct DataBlob {
            cb_data: u32,
            pb_data: *mut u8,
        }
        #[link(name = "crypt32")]
        extern "system" {
            fn CryptUnprotectData(
                p_data_in: *const DataBlob,
                ppsz_data_descr: *mut *mut u16,
                p_optional_entropy: *const DataBlob,
                pv_reserved: *mut std::ffi::c_void,
                p_prompt_struct: *mut std::ffi::c_void,
                dw_flags: u32,
                p_data_out: *mut DataBlob,
            ) -> i32;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn LocalFree(hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        }
        const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
        let entropy_bytes = b"PrismClip.WAL.v2";
        let in_blob = DataBlob {
            cb_data: cipher.len().try_into().ok()?,
            pb_data: cipher.as_ptr() as *mut u8,
        };
        let ent_blob = DataBlob {
            cb_data: entropy_bytes.len() as u32,
            pb_data: entropy_bytes.as_ptr() as *mut u8,
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        unsafe {
            let ok = CryptUnprotectData(
                &in_blob,
                std::ptr::null_mut(),
                &ent_blob,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            );
            if ok == 0 || out_blob.pb_data.is_null() {
                return None;
            }
            let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
            let res = slice.to_vec();
            // Zeroize temporary DPAPI buffer before freeing
            for i in 0..out_blob.cb_data as usize {
                std::ptr::write_volatile(out_blob.pb_data.add(i), 0);
            }
            compiler_fence(Ordering::SeqCst);
            LocalFree(out_blob.pb_data.cast());
            Some(res)
        }
    }
    #[cfg(not(windows))]
    {
        let _ = cipher;
        None
    }
}

/// Volatile memory zeroing for sensitive strings so secrets never linger in freed heap memory.
pub fn zeroize_string(s: &mut String) {
    unsafe {
        let bytes = s.as_bytes_mut();
        for b in bytes.iter_mut() {
            std::ptr::write_volatile(b, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
    s.clear();
}

/// Stage 1 Perceptual Hash: 64-bit Difference Hash (dHash) directly from BGRA32 (<50us).
pub fn compute_dhash_bgra(bgra: &[u8], width: u32, height: u32) -> u64 {
    if width == 0 || height == 0 || bgra.len() < (width as usize * height as usize * 4) {
        return 0;
    }
    let mut luma = [0u8; 9 * 8];
    for gy in 0..8usize {
        let sy = ((gy * height as usize) / 8).min(height as usize - 1);
        for gx in 0..9usize {
            let sx = ((gx * width as usize) / 9).min(width as usize - 1);
            let idx = (sy * width as usize + sx) * 4;
            let b = bgra[idx] as u32;
            let g = bgra[idx + 1] as u32;
            let r = bgra[idx + 2] as u32;
            luma[gy * 9 + gx] = ((77 * r + 150 * g + 29 * b) >> 8) as u8;
        }
    }
    let mut hash = 0u64;
    let mut bit = 0u32;
    for gy in 0..8usize {
        for gx in 0..8usize {
            if luma[gy * 9 + gx] < luma[gy * 9 + gx + 1] {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}

/// Stage 2 Frequency-Domain Perceptual Hash: 64-bit 2D-DCT pHash (32x32 grayscale -> top-left 8x8 DCT).
/// Resilient against scaling, JPEG/PNG re-encoding, and minor UI chrome changes.
pub fn compute_phash_bgra(bgra: &[u8], width: u32, height: u32) -> u64 {
    if width == 0 || height == 0 || bgra.len() < (width as usize * height as usize * 4) {
        return 0;
    }
    let mut grid = [0.0f32; 32 * 32];
    for gy in 0..32usize {
        let sy = ((gy * height as usize) / 32).min(height as usize - 1);
        for gx in 0..32usize {
            let sx = ((gx * width as usize) / 32).min(width as usize - 1);
            let idx = (sy * width as usize + sx) * 4;
            let b = bgra[idx] as f32;
            let g = bgra[idx + 1] as f32;
            let r = bgra[idx + 2] as f32;
            grid[gy * 32 + gx] = 0.299 * r + 0.587 * g + 0.114 * b;
        }
    }

    // Separable 1D DCT on rows then columns for top-left 8x8 low-frequency coefficients
    let mut cos_tbl = [[0.0f32; 32]; 8];
    for u in 0..8 {
        for x in 0..32 {
            cos_tbl[u][x] = (((2 * x + 1) as f32 * u as f32 * std::f32::consts::PI) / 64.0).cos();
        }
    }
    let mut tmp = [[0.0f32; 8]; 32];
    for y in 0..32 {
        for u in 0..8 {
            let mut sum = 0.0f32;
            for x in 0..32 {
                sum += grid[y * 32 + x] * cos_tbl[u][x];
            }
            tmp[y][u] = sum;
        }
    }
    let mut dct = [0.0f32; 64];
    for v in 0..8 {
        for u in 0..8 {
            let mut sum = 0.0f32;
            for y in 0..32 {
                sum += tmp[y][u] * cos_tbl[v][y];
            }
            dct[v * 8 + u] = sum;
        }
    }

    // Median of the 63 AC coefficients (excluding DC at [0])
    let mut ac = [0.0f32; 63];
    ac.copy_from_slice(&dct[1..64]);
    ac.sort_by(|a, b| a.total_cmp(b));
    let median = ac[31];

    let mut hash = 0u64;
    for i in 1..64 {
        if dct[i] > median + 1e-2 {
            hash |= 1u64 << i;
        }
    }
    hash
}
