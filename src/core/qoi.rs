/// Pure-Rust, zero-dependency QOI (Quite OK Image, v1.0 spec) codec + fast area-box BGRA thumbnail downscaler.
/// Encodes/decodes 128x72 BGRA thumbnails in <50us directly for Direct2D ID2D1Bitmap upload.

const QOI_MAGIC: [u8; 4] = *b"qoif";
const QOI_OP_INDEX: u8 = 0x00;
const QOI_OP_DIFF: u8 = 0x40;
const QOI_OP_LUMA: u8 = 0x80;
const QOI_OP_RUN: u8 = 0xC0;
const QOI_OP_RGB: u8 = 0xFE;
const QOI_OP_RGBA: u8 = 0xFF;
const QOI_MASK_2: u8 = 0xC0;

#[inline]
fn hash_px(r: u8, g: u8, b: u8, a: u8) -> usize {
    ((r as usize) * 3 + (g as usize) * 5 + (b as usize) * 7 + (a as usize) * 11) & 63
}

/// Encodes a top-down BGRA32 buffer into QOI format (swizzling B<->R on the fly).
pub fn encode_bgra_to_qoi(bgra: &[u8], width: u32, height: u32) -> Vec<u8> {
    let px_count = (width as usize).saturating_mul(height as usize);
    if px_count == 0 || bgra.len() < px_count * 4 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(14 + px_count * 2 + 8);
    out.extend_from_slice(&QOI_MAGIC);
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.push(4); // RGBA channels
    out.push(0); // sRGB with linear alpha

    let mut index = [[0u8; 4]; 64];
    let mut prev = [0u8, 0u8, 0u8, 255u8];
    let mut run = 0u8;

    for p in 0..px_count {
        let off = p * 4;
        let px = [bgra[off + 2], bgra[off + 1], bgra[off], bgra[off + 3]]; // R, G, B, A

        if px == prev {
            run += 1;
            if run == 62 || p + 1 == px_count {
                out.push(QOI_OP_RUN | (run - 1));
                run = 0;
            }
            continue;
        }
        if run > 0 {
            out.push(QOI_OP_RUN | (run - 1));
            run = 0;
        }

        let idx = hash_px(px[0], px[1], px[2], px[3]);
        if index[idx] == px {
            out.push(QOI_OP_INDEX | (idx as u8));
        } else {
            index[idx] = px;
            if px[3] == prev[3] {
                let vr = px[0].wrapping_sub(prev[0]) as i8;
                let vg = px[1].wrapping_sub(prev[1]) as i8;
                let vb = px[2].wrapping_sub(prev[2]) as i8;
                let vg_r = vr.wrapping_sub(vg);
                let vg_b = vb.wrapping_sub(vg);

                if (-2..=1).contains(&vr) && (-2..=1).contains(&vg) && (-2..=1).contains(&vb) {
                    out.push(
                        QOI_OP_DIFF
                            | (((vr + 2) as u8) << 4)
                            | (((vg + 2) as u8) << 2)
                            | ((vb + 2) as u8),
                    );
                } else if (-32..=31).contains(&vg)
                    && (-8..=7).contains(&vg_r)
                    && (-8..=7).contains(&vg_b)
                {
                    out.push(QOI_OP_LUMA | ((vg + 32) as u8));
                    out.push((((vg_r + 8) as u8) << 4) | ((vg_b + 8) as u8));
                } else {
                    out.push(QOI_OP_RGB);
                    out.push(px[0]);
                    out.push(px[1]);
                    out.push(px[2]);
                }
            } else {
                out.push(QOI_OP_RGBA);
                out.extend_from_slice(&px);
            }
        }
        prev = px;
    }

    out.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 1]);
    out
}

/// Decodes a QOI byte stream directly into a top-down BGRA32 buffer ready for Direct2D.
pub fn decode_qoi_to_bgra(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if data.len() < 22 || data[0..4] != QOI_MAGIC {
        return None;
    }
    let width = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    let height = u32::from_be_bytes([data[8], data[9], data[10], data[11]]);
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return None;
    }
    let px_count = (width as usize).checked_mul(height as usize)?;
    let mut out = vec![0u8; px_count * 4];
    let mut index = [[0u8; 4]; 64];
    let mut px = [0u8, 0u8, 0u8, 255u8];
    let mut run = 0u8;
    let mut pos = 14usize;
    let end = data.len().saturating_sub(8);

    for p in 0..px_count {
        if run > 0 {
            run -= 1;
        } else if pos < end {
            let b1 = data[pos];
            pos += 1;
            if b1 == QOI_OP_RGB && pos + 3 <= end {
                px[0] = data[pos];
                px[1] = data[pos + 1];
                px[2] = data[pos + 2];
                pos += 3;
            } else if b1 == QOI_OP_RGBA && pos + 4 <= end {
                px[0] = data[pos];
                px[1] = data[pos + 1];
                px[2] = data[pos + 2];
                px[3] = data[pos + 3];
                pos += 4;
            } else if (b1 & QOI_MASK_2) == QOI_OP_INDEX {
                px = index[(b1 & 0x3F) as usize];
            } else if (b1 & QOI_MASK_2) == QOI_OP_DIFF {
                px[0] = px[0].wrapping_add(((b1 >> 4) & 0x03).wrapping_sub(2));
                px[1] = px[1].wrapping_add(((b1 >> 2) & 0x03).wrapping_sub(2));
                px[2] = px[2].wrapping_add((b1 & 0x03).wrapping_sub(2));
            } else if (b1 & QOI_MASK_2) == QOI_OP_LUMA && pos < end {
                let b2 = data[pos];
                pos += 1;
                let vg = (b1 & 0x3F).wrapping_sub(32);
                px[0] = px[0].wrapping_add(vg.wrapping_sub(8).wrapping_add((b2 >> 4) & 0x0F));
                px[1] = px[1].wrapping_add(vg);
                px[2] = px[2].wrapping_add(vg.wrapping_sub(8).wrapping_add(b2 & 0x0F));
            } else if (b1 & QOI_MASK_2) == QOI_OP_RUN {
                run = b1 & 0x3F;
            }
            index[hash_px(px[0], px[1], px[2], px[3])] = px;
        }
        let off = p * 4;
        out[off] = px[2]; // B
        out[off + 1] = px[1]; // G
        out[off + 2] = px[0]; // R
        out[off + 3] = px[3]; // A
    }
    Some((width, height, out))
}

/// Area-averaging box downscaler preserving aspect ratio inside (max_w, max_h) for sharp thumbnails.
pub fn downscale_bgra_thumbnail(
    src: &[u8],
    sw: u32,
    sh: u32,
    max_w: u32,
    max_h: u32,
) -> (u32, u32, Vec<u8>) {
    if sw == 0 || sh == 0 || src.len() < (sw as usize * sh as usize * 4) {
        return (0, 0, Vec::new());
    }
    let scale = (max_w as f32 / sw as f32).min(max_h as f32 / sh as f32).min(1.0);
    let dw = ((sw as f32 * scale).round() as u32).max(1);
    let dh = ((sh as f32 * scale).round() as u32).max(1);
    if dw == sw && dh == sh {
        return (sw, sh, src[..(sw as usize * sh as usize * 4)].to_vec());
    }

    let mut dst = vec![0u8; dw as usize * dh as usize * 4];
    for dy in 0..dh as usize {
        let y0 = (dy * sh as usize) / dh as usize;
        let y1 = (((dy + 1) * sh as usize) / dh as usize).max(y0 + 1).min(sh as usize);
        for dx in 0..dw as usize {
            let x0 = (dx * sw as usize) / dw as usize;
            let x1 = (((dx + 1) * sw as usize) / dw as usize).max(x0 + 1).min(sw as usize);
            let mut sum = [0u32; 4];
            let mut cnt = 0u32;
            for sy in y0..y1 {
                let row = sy * sw as usize;
                for sx in x0..x1 {
                    let i = (row + sx) * 4;
                    sum[0] += src[i] as u32;
                    sum[1] += src[i + 1] as u32;
                    sum[2] += src[i + 2] as u32;
                    sum[3] += src[i + 3] as u32;
                    cnt += 1;
                }
            }
            let di = (dy * dw as usize + dx) * 4;
            let c = cnt.max(1);
            dst[di] = (sum[0] / c) as u8;
            dst[di + 1] = (sum[1] / c) as u8;
            dst[di + 2] = (sum[2] / c) as u8;
            dst[di + 3] = (sum[3] / c) as u8;
        }
    }
    (dw, dh, dst)
}
