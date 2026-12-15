//! Bounded DEC Sixel decoding. Images use square pixels at their declared size.
use std::sync::Arc;

const EDGE: usize = 2048;
const MAX_PAYLOAD: usize = 4 * 1024 * 1024;

#[derive(Debug)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Graphic {
    pub image: Arc<Image>,
    pub col: usize,
    pub row: isize,
    pub cell_width: u16,
    pub cell_height: u16,
}

pub struct Parser {
    parser: vte::Parser,
    capture: Capture,
    pending: Option<Image>,
}

impl Default for Parser {
    fn default() -> Self {
        Self {
            parser: vte::Parser::new(),
            capture: Capture::default(),
            pending: None,
        }
    }
}

impl Parser {
    pub fn take_sync_end(&mut self) -> bool {
        std::mem::take(&mut self.capture.sync_end)
    }

    pub fn advance(&mut self, byte: u8) -> Option<Image> {
        if matches!(byte, 0x18 | 0x1a) {
            self.capture.active = false;
            self.pending = None;
        }
        let pending = self.pending.take();
        self.parser.advance(&mut self.capture, &[byte]);
        let completed = self.capture.completed.take();
        if byte == 0x1b {
            self.pending = completed;
            return None;
        }
        if byte == b'\\' {
            pending
        } else if byte == 0x9c {
            completed
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Capture {
    sync_end: bool,
    active: bool,
    overflow: bool,
    transparent: bool,
    data: Vec<u8>,
    completed: Option<Image>,
}

impl vte::Perform for Capture {
    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        ignore: bool,
        action: char,
    ) {
        if !ignore
            && action == 'l'
            && intermediates == b"?"
            && params.iter().any(|p| p.first() == Some(&2026))
        {
            self.sync_end = true;
        }
    }

    fn hook(&mut self, params: &vte::Params, intermediates: &[u8], ignore: bool, action: char) {
        self.active = action == 'q' && intermediates.is_empty() && !ignore;
        self.overflow = false;
        self.transparent = params.iter().nth(1).and_then(|p| p.first()).copied() == Some(1);
        self.data.clear();
    }

    fn put(&mut self, byte: u8) {
        if self.active && !self.overflow {
            if self.data.len() == MAX_PAYLOAD {
                self.overflow = true;
                self.data.clear();
            } else {
                self.data.push(byte);
            }
        }
    }

    fn execute(&mut self, byte: u8) {
        if matches!(byte, 0x18 | 0x1a) {
            self.active = false;
        }
    }

    fn unhook(&mut self) {
        if self.active && !self.overflow {
            self.completed = decode(&self.data, self.transparent);
        }
        self.active = false;
        self.data.clear();
    }
}

fn number(data: &[u8], pos: &mut usize) -> Option<usize> {
    let start = *pos;
    let mut value = 0usize;
    while let Some(b'0'..=b'9') = data.get(*pos) {
        value = value
            .checked_mul(10)?
            .checked_add(usize::from(data[*pos] - b'0'))?;
        *pos += 1;
    }
    (*pos > start).then_some(value)
}

fn parameters(data: &[u8], pos: &mut usize) -> Option<Vec<usize>> {
    let mut values = Vec::new();
    values.push(number(data, pos)?);
    while data.get(*pos) == Some(&b';') {
        *pos += 1;
        if values.len() >= 5 {
            return None;
        }
        values.push(number(data, pos)?);
    }
    Some(values)
}

fn hls(hue: usize, light: usize, saturation: usize) -> Option<[u8; 4]> {
    if hue > 360 || light > 100 || saturation > 100 {
        return None;
    }
    // DEC's hue origin is blue, whereas the conventional HSL origin is red.
    let h = ((hue + 240) % 360) as f32 / 60.0;
    let l = light as f32 / 100.0;
    let s = saturation as f32 / 100.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let rgb = match h as usize {
        0 => [c, x, 0.0],
        1 => [x, c, 0.0],
        2 => [0.0, c, x],
        3 => [0.0, x, c],
        4 => [x, 0.0, c],
        _ => [c, 0.0, x],
    };
    let rgb = rgb.map(|v| ((v + l - c / 2.0) * 255.0).round() as u8);
    Some([rgb[0], rgb[1], rgb[2], 255])
}

fn decode(data: &[u8], transparent: bool) -> Option<Image> {
    let mut palette = [[0, 0, 0, 255]; 256];
    let defaults = [
        [0, 0, 0],
        [51, 51, 204],
        [204, 33, 33],
        [51, 204, 51],
        [204, 51, 204],
        [51, 204, 204],
        [204, 204, 51],
        [135, 135, 135],
        [66, 66, 66],
        [84, 84, 255],
        [255, 84, 84],
        [84, 255, 84],
        [255, 84, 255],
        [84, 255, 255],
        [255, 255, 84],
        [255, 255, 255],
    ];
    for (slot, rgb) in palette.iter_mut().zip(defaults) {
        *slot = [rgb[0], rgb[1], rgb[2], 255];
    }
    let background = if transparent { [0; 4] } else { palette[0] };
    // One bounded allocation per image prevents repeat/raster attributes from
    // requesting arbitrary allocation sizes. The final result is tightly packed.
    let mut canvas = vec![background; EDGE * EDGE];
    let (mut x, mut y, mut width, mut height) = (0usize, 0usize, 0usize, 0usize);
    let mut selected = 0usize;
    let mut work = 0usize;
    let mut pos = 0;
    while pos < data.len() {
        let byte = data[pos];
        pos += 1;
        match byte {
            b'#' => {
                let values = parameters(data, &mut pos)?;
                selected = *values.first()?;
                if selected >= palette.len() {
                    return None;
                }
                match values.as_slice() {
                    [_] => {}
                    [_, 2, r, g, b] if *r <= 100 && *g <= 100 && *b <= 100 => {
                        palette[selected] = [
                            (*r * 255 / 100) as u8,
                            (*g * 255 / 100) as u8,
                            (*b * 255 / 100) as u8,
                            255,
                        ];
                    }
                    [_, 1, h, l, s] => palette[selected] = hls(*h, *l, *s)?,
                    _ => return None,
                }
            }
            b'"' => {
                let values = parameters(data, &mut pos)?;
                if values.len() == 4 {
                    if values[2] > EDGE || values[3] > EDGE {
                        return None;
                    }
                    width = width.max(values[2]);
                    height = height.max(values[3]);
                } else if values.len() != 2 {
                    return None;
                }
            }
            b'$' => x = 0,
            b'-' => {
                x = 0;
                y = y.checked_add(6)?;
                if y >= EDGE {
                    return None;
                }
            }
            b'!' | b'?'..=b'~' => {
                let (repeat, bits) = if byte == b'!' {
                    let repeat = number(data, &mut pos)?;
                    let sixel = *data.get(pos)?;
                    pos += 1;
                    if !(b'?'..=b'~').contains(&sixel) || repeat == 0 {
                        return None;
                    }
                    (repeat, sixel - b'?')
                } else {
                    (1, byte - b'?')
                };
                let end = x.checked_add(repeat)?;
                if end > EDGE {
                    return None;
                }
                work = work.checked_add(repeat * 6)?;
                if work > 32 * 1024 * 1024 {
                    return None;
                }
                for bit in 0..6 {
                    if bits & (1 << bit) != 0 {
                        let row = y.checked_add(bit)?;
                        if row >= EDGE {
                            return None;
                        }
                        for pixel in &mut canvas[row * EDGE + x..row * EDGE + end] {
                            *pixel = palette[selected];
                        }
                        height = height.max(row + 1);
                    }
                }
                x = end;
                width = width.max(x);
            }
            b'\n' | b'\r' | b'\t' => {}
            _ => return None,
        }
    }
    if width == 0 || height == 0 {
        return None;
    }
    let mut pixels = Vec::with_capacity(width * height * 4);
    for row in canvas.chunks_exact(EDGE).take(height) {
        for pixel in &row[..width] {
            pixels.extend_from_slice(pixel);
        }
    }
    Some(Image {
        width: width as u32,
        height: height as u32,
        pixels,
    })
}
