// SPDX-License-Identifier: GPL-3.0-only
//! What FilesCtrl reads from a picture's bytes without decoding it: the EXIF fields the viewer's Info
//! sheet shows (camera, lens, exposure, date taken), as in ImageViewerScreen.kt (ExifInterface).


#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exif {
    pub date_time_original: Option<String>,
    pub offset_time: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub lens: Option<String>,
    pub f_number: Option<f64>,
    pub exposure: Option<f64>,
    pub iso: Option<u32>,
    pub focal: Option<f64>,
    pub lat_lon: Option<(f64, f64)>,
    pub orientation: u16,
}

/// The EXIF (TIFF) block of a JPEG, PNG, WebP, HEIF/AVIF or TIFF file's bytes.
pub fn tiff_block(head: &[u8]) -> Option<Vec<u8>> {
    if head.starts_with(&[0xFF, 0xD8]) {
        // JPEG: the APP1 "Exif" segment.
        let mut pos = 2usize;
        for _ in 0..64 {
            let m = head.get(pos..pos + 4)?;
            if m[0] != 0xFF || m[1] == 0xDA || m[1] == 0xD9 {
                return None;
            }
            let len = u16::from_be_bytes([m[2], m[3]]) as usize;
            if m[1] == 0xE1 && len > 8 {
                let seg = head.get(pos + 4..pos + 2 + len)?;
                if seg.starts_with(b"Exif\0\0") {
                    return Some(seg[6..].to_vec());
                }
            }
            pos += 2 + len;
        }
        return None;
    }
    if head.starts_with(b"\x89PNG") {
        let mut i = 8;
        while i + 8 <= head.len() {
            let len = u32::from_be_bytes(head[i..i + 4].try_into().ok()?) as usize;
            if &head[i + 4..i + 8] == b"eXIf" {
                return head.get(i + 8..i + 8 + len).map(|s| s.to_vec());
            }
            i += 12 + len;
        }
        return None;
    }
    if head.starts_with(b"II*\0") || head.starts_with(b"MM\0*") {
        return Some(head.to_vec());
    }
    if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        let mut i = 12;
        while i + 8 <= head.len() {
            let len = u32::from_le_bytes(head[i + 4..i + 8].try_into().ok()?) as usize;
            if &head[i..i + 4] == b"EXIF" {
                let d = head.get(i + 8..i + 8 + len)?;
                return Some(d.strip_prefix(b"Exif\0\0").unwrap_or(d).to_vec());
            }
            i += 8 + len + (len & 1);
        }
        return None;
    }
    // HEIF, AVIF and others: the Exif item, found by its header.
    let at = find(head, b"Exif\0\0MM\0*").or_else(|| find(head, b"Exif\0\0II*\0"))?;
    Some(head[at + 6..].to_vec())
}

pub fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

struct Tiff<'a> {
    b: &'a [u8],
    le: bool,
}

impl Tiff<'_> {
    fn u16(&self, o: usize) -> Option<u16> {
        let s = self.b.get(o..o + 2)?;
        Some(if self.le { u16::from_le_bytes([s[0], s[1]]) } else { u16::from_be_bytes([s[0], s[1]]) })
    }
    fn u32(&self, o: usize) -> Option<u32> {
        let s = self.b.get(o..o + 4)?;
        let a = [s[0], s[1], s[2], s[3]];
        Some(if self.le { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) })
    }
    /// (tag, type, count, value offset field position) of every entry in the IFD at [o].
    fn entries(&self, o: usize) -> Vec<(u16, u16, u32, usize)> {
        let Some(n) = self.u16(o) else { return vec![] };
        (0..n.min(512) as usize).filter_map(|i| {
            let e = o + 2 + i * 12;
            Some((self.u16(e)?, self.u16(e + 2)?, self.u32(e + 4)?, e + 8))
        }).collect()
    }
    fn data(&self, ty: u16, count: u32, field: usize) -> Option<usize> {
        let size = match ty { 1 | 2 | 7 => 1, 3 => 2, 4 | 9 => 4, 5 | 10 => 8, _ => return None } * count as usize;
        if size <= 4 { Some(field) } else { self.u32(field).map(|x| x as usize) }
    }
    fn string(&self, ty: u16, count: u32, field: usize) -> Option<String> {
        let at = self.data(ty, count, field)?;
        let s = self.b.get(at..at + count as usize)?;
        let s = String::from_utf8_lossy(s).trim_matches(char::from(0)).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
    fn rational(&self, ty: u16, field: usize, index: usize) -> Option<f64> {
        let at = self.data(ty, 1 + index as u32, field)? + index * 8;
        let (n, d) = (self.u32(at)?, self.u32(at + 4)?);
        if d == 0 {
            return None;
        }
        Some(if ty == 10 { n as i32 as f64 / d as i32 as f64 } else { n as f64 / d as f64 })
    }
    fn number(&self, ty: u16, field: usize) -> Option<u32> {
        match ty {
            3 => self.u16(field).map(|x| x as u32),
            4 => self.u32(field),
            _ => None,
        }
    }
}

pub fn parse_tiff(b: &[u8]) -> Option<Exif> {
    let le = match b.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let t = Tiff { b, le };
    let mut x = Exif { orientation: 1, ..Default::default() };
    let ifd0 = t.u32(4)? as usize;
    let (mut exif_ifd, mut gps_ifd) = (None, None);
    for (tag, ty, count, field) in t.entries(ifd0) {
        match tag {
            0x010F => x.make = t.string(ty, count, field),
            0x0110 => x.model = t.string(ty, count, field),
            0x0112 => x.orientation = t.number(ty, field).unwrap_or(1) as u16,
            0x8769 => exif_ifd = t.u32(field).map(|v| v as usize),
            0x8825 => gps_ifd = t.u32(field).map(|v| v as usize),
            _ => {}
        }
    }
    let mut offset_any = None;
    if let Some(o) = exif_ifd {
        for (tag, ty, count, field) in t.entries(o) {
            match tag {
                0x9003 => x.date_time_original = t.string(ty, count, field),
                0x9011 => x.offset_time = t.string(ty, count, field),
                0x9010 => offset_any = t.string(ty, count, field),
                0xA434 => x.lens = t.string(ty, count, field),
                0x829D => x.f_number = t.rational(ty, field, 0),
                0x829A => x.exposure = t.rational(ty, field, 0),
                0x8827 => x.iso = t.number(ty, field),
                0x920A => x.focal = t.rational(ty, field, 0),
                _ => {}
            }
        }
    }
    if x.offset_time.is_none() {
        x.offset_time = offset_any;
    }
    if let Some(o) = gps_ifd {
        let (mut lat, mut lon, mut lat_ref, mut lon_ref) = (None, None, 'N', 'E');
        for (tag, ty, count, field) in t.entries(o) {
            let dms = || Some(t.rational(ty, field, 0)? + t.rational(ty, field, 1)? / 60.0 + t.rational(ty, field, 2)? / 3600.0);
            match tag {
                1 => lat_ref = t.string(ty, count, field).and_then(|s| s.chars().next()).unwrap_or('N'),
                2 => lat = dms(),
                3 => lon_ref = t.string(ty, count, field).and_then(|s| s.chars().next()).unwrap_or('E'),
                4 => lon = dms(),
                _ => {}
            }
        }
        if let (Some(a), Some(o)) = (lat, lon) {
            x.lat_lon = Some((if lat_ref == 'S' { -a } else { a }, if lon_ref == 'W' { -o } else { o }));
        }
    }
    Some(x)
}

/// The EXIF of a picture's bytes.
pub fn read_exif(bytes: &[u8]) -> Option<Exif> {
    parse_tiff(&tiff_block(bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Broken and hostile EXIF blocks (random bytes, every truncation, offsets and counts pointing
    /// anywhere, both byte orders): parsing gives Some or None, never panics or loops.
    #[test]
    fn hostile_exif_never_panics() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut base = b"II*\0\x08\0\0\0\x03\0\x0f\x01\x02\0\xff\xff\xff\x7f\x20\0\0\0\x69\x87\x04\0\x01\0\0\0\x30\0\0\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0".to_vec();
        base.resize(96, 0);
        for i in 0..base.len() {
            let _ = parse_tiff(&base[..i]);
        }
        for round in 0..3000 {
            let mut b = if round % 2 == 0 { base.clone() } else { b"MM\0*\0\0\0\x08".to_vec() };
            let n = 8 + (rnd() % 200) as usize;
            b.resize(n.max(b.len()), 0);
            for _ in 0..(1 + rnd() % 12) {
                let at = (rnd() as usize) % b.len();
                b[at] = rnd() as u8;
            }
            let _ = parse_tiff(&b);
        }
    }

    fn tiff() -> Vec<u8> {
        // Big-endian TIFF: IFD0 with Make, Orientation=6, ExifIFD; ExifIFD with DateTimeOriginal and FNumber.
        let mut b = b"MM\0*\0\0\0\x08".to_vec();
        let entries = |n: u16| n.to_be_bytes().to_vec();
        b.extend(entries(3));
        b.extend([0x01, 0x0F, 0, 2, 0, 0, 0, 4]);
        b.extend(b"Fp6\0");
        b.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0]);
        let exif_at = 8 + 2 + 3 * 12 + 4;
        b.extend([0x87, 0x69, 0, 4, 0, 0, 0, 1]);
        b.extend((exif_at as u32).to_be_bytes());
        b.extend([0, 0, 0, 0]);
        let data_at = exif_at + 2 + 2 * 12 + 4;
        b.extend(entries(2));
        b.extend([0x90, 0x03, 0, 2, 0, 0, 0, 20]);
        b.extend((data_at as u32).to_be_bytes());
        b.extend([0x82, 0x9D, 0, 5, 0, 0, 0, 1]);
        b.extend((data_at as u32 + 20).to_be_bytes());
        b.extend([0, 0, 0, 0]);
        b.extend(b"2024:02:29 23:30:00\0");
        b.extend(18u32.to_be_bytes());
        b.extend(10u32.to_be_bytes());
        b
    }

    #[test]
    fn parses_exif() {
        let x = parse_tiff(&tiff()).unwrap();
        assert_eq!(x.make.as_deref(), Some("Fp6"));
        assert_eq!(x.orientation, 6);
        assert_eq!(x.date_time_original.as_deref(), Some("2024:02:29 23:30:00"));
        assert_eq!(x.f_number, Some(1.8));
    }

    #[test]
    fn exif_in_a_jpeg() {
        // A synthetic JPEG: SOI, APP1 Exif with the TIFF block above, EOI.
        let t = tiff();
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE1];
        j.extend(((t.len() + 8) as u16).to_be_bytes());
        j.extend(b"Exif\0\0");
        j.extend(&t);
        j.extend([0xFF, 0xD9]);
        let x = read_exif(&j).unwrap();
        assert_eq!(x.make.as_deref(), Some("Fp6"));
        assert_eq!(x.date_time_original.as_deref(), Some("2024:02:29 23:30:00"));
        assert!(read_exif(b"not a picture").is_none());
    }
}
