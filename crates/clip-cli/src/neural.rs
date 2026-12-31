//! Isolated CTC inference. Only this short-lived process parses model graphs.
//! The desktop supplies one bounded grayscale tile and enforces a deadline.
mod lines;

use image::{GrayImage, imageops};
use rten::{Dimension, Model};
use rten_tensor::{Layout, NdTensor};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};
use zeroize::Zeroizing;

const TINY: &[u8] = include_bytes!("../../../assets/ocr/ppocrv6-tiny.onnx");
const MODEL_BYTES: usize = 96 * 1024 * 1024;
const ALPHABET_BYTES: usize = 1024 * 1024;
const TILE_BYTES: usize = 4096 * 1024;

fn bounded(input: impl Read, limit: usize) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    input.take(limit as u64 + 1).read_to_end(&mut data).ok()?;
    (data.len() <= limit).then_some(data)
}

fn file(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let input = File::open(path).ok()?;
    let meta = input.metadata().ok()?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return None;
    }
    bounded(input, limit)
}

fn tile(bytes: Vec<u8>) -> Option<GrayImage> {
    let rest = bytes.strip_prefix(b"P5\n")?;
    let n = rest.iter().position(|&b| b == b'\n')?;
    let (w, h) = std::str::from_utf8(&rest[..n]).ok()?.split_once(' ')?;
    let (w, h) = (w.parse::<u32>().ok()?, h.parse::<u32>().ok()?);
    let data = rest[n..].strip_prefix(b"\n255\n")?;
    if !(1..=4096).contains(&w)
        || !(1..=4096).contains(&h)
        || data.len() != (w * h) as usize
        || data.len() > TILE_BYTES
    {
        return None;
    }
    GrayImage::from_raw(w, h, data.to_vec())
}

fn alphabet(model: &Model, path: &Path) -> Option<String> {
    if let Some(chars) = model.metadata().get("character") {
        return (chars.len() <= ALPHABET_BYTES).then(|| chars.to_owned());
    }
    let sidecar = path.with_extension("txt");
    let path = if sidecar.try_exists().ok()? {
        sidecar
    } else {
        path.with_file_name("keys.txt")
    };
    String::from_utf8(file(&path, ALPHABET_BYTES)?).ok()
}

fn labels(alphabet: &str) -> Option<Vec<&str>> {
    // Blank is class zero. Leading spaces (including full-width ones) are labels.
    let mut labels = vec![""];
    for entry in alphabet.trim_start_matches('\u{feff}').lines() {
        if entry.is_empty()
            || entry.len() > 64
            || entry.chars().any(char::is_control)
            || labels.len() >= 65536
        {
            return None;
        }
        labels.push(entry);
    }
    (labels.len() > 1).then_some(labels)
}

// A recognizer can discard white gutters entirely, joining names and prices.
// Map column gaps to the nearest time steps before collapsing the CTC path.
fn gutters(image: &GrayImage, width: u32, steps: usize) -> Vec<usize> {
    let (w, h) = image.dimensions();
    let mut result = Vec::new();
    let mut start = 0;
    for x in 0..w {
        if (0..h).any(|y| image.get_pixel(x, y)[0] < 172) {
            if start > 0 && x - start >= h {
                result.push((start + x) as usize * steps / (2 * width as usize));
            }
            start = x + 1;
        }
    }
    result
}

fn decode(scores: &[f32], classes: usize, labels: &[&str], gaps: &[usize]) -> Option<String> {
    // Some Paddle exports have one additional space class outside the dictionary.
    if classes < 2
        || !(labels.len()..=labels.len() + 1).contains(&classes)
        || scores.is_empty()
        || !scores.len().is_multiple_of(classes)
    {
        return None;
    }
    let mut previous = 0;
    let mut text = String::new();
    let mut column = false;
    for (time, row) in scores.chunks_exact(classes).enumerate() {
        if gaps.binary_search(&time).is_ok() {
            column = true;
            previous = 0;
        }
        let mut best = 0;
        for (index, value) in row.iter().enumerate() {
            if !value.is_finite() {
                return None;
            }
            if *value > row[best] {
                best = index;
            }
        }
        if best != previous && best != 0 {
            let symbol = labels.get(best).copied().unwrap_or(" ");
            if column {
                if symbol.trim().is_empty() {
                    continue;
                }
                text.truncate(text.trim_end().len());
                if !text.is_empty() {
                    text.push('\t');
                }
                column = false;
            }
            text.push_str(symbol);
        }
        previous = best;
    }
    Some(text)
}

struct Recognizer<'a> {
    graph: &'a Model,
    labels: Vec<&'a str>,
    channels: usize,
    height: u32,
    width: Option<u32>,
}

impl<'a> Recognizer<'a> {
    fn new(graph: &'a Model, alphabet: &'a str) -> Option<Self> {
        use Dimension::{Fixed, Symbolic};
        let [input] = graph.input_ids() else {
            return None;
        };
        let [output] = graph.output_ids() else {
            return None;
        };
        let shape = graph.node_info(*input)?.shape()?;
        let [Fixed(1) | Symbolic(_), channels, height, width] = shape.as_slice() else {
            return None;
        };
        if graph
            .node_info(*output)?
            .shape()
            .is_some_and(|s| s.len() != 3)
        {
            return None;
        }
        Some(Self {
            graph,
            labels: labels(alphabet)?,
            channels: match channels {
                Fixed(1) => 1,
                Fixed(3) | Symbolic(_) => 3,
                _ => return None,
            },
            height: match height {
                Fixed(n @ 16..=96) => *n as u32,
                Symbolic(_) => 48,
                _ => return None,
            },
            width: match width {
                Fixed(n @ 16..=2048) => Some(*n as u32),
                Symbolic(_) => None,
                _ => return None,
            },
        })
    }

    fn line(&self, line: &GrayImage) -> Option<String> {
        let h = self.height;
        let w = (line.width() * h).div_ceil(line.height()).clamp(16, 2048);
        let width = self.width.unwrap_or(w);
        let row = imageops::resize(line, w.min(width), h, imageops::FilterType::Triangle);
        let mut input = Vec::with_capacity(self.channels * (width * h) as usize);
        for _ in 0..self.channels {
            for pixels in row.chunks_exact(row.width() as usize) {
                input.extend(pixels.iter().map(|&v| f32::from(v) / 127.5 - 1.));
                input.resize(input.len() + (width - row.width()) as usize, 0.);
            }
        }
        let tensor = NdTensor::from_data([1, self.channels, h as usize, width as usize], input);
        let output: NdTensor<f32, 3> = self
            .graph
            .run_one(tensor.into(), None)
            .ok()?
            .try_into()
            .ok()?;
        let [1, steps, classes] = output.shape() else {
            return None;
        };
        if steps > 4096 {
            return None;
        }
        decode(
            &output.into_data(),
            classes,
            &self.labels,
            &gutters(&row, width, steps),
        )
    }
}

fn recognize(path: &Path, tile: &GrayImage) -> Option<Zeroizing<String>> {
    // Loading bytes instead of a model path disables ONNX external data reads.
    let graph = if path == Path::new("builtin") {
        Model::load_static_slice(TINY)
    } else {
        Model::load(file(path, MODEL_BYTES)?)
    }
    .ok()?;
    let alphabet = alphabet(&graph, path)?;
    let recognizer = Recognizer::new(&graph, &alphabet)?;
    let mut result = Zeroizing::new(String::new());
    let crops = lines::lines(tile)?;
    if crops.is_empty() {
        // Validate operators and class count even for the blank model probe.
        recognizer.line(&GrayImage::new(96, 48))?;
    }
    for crop in crops {
        let line = Zeroizing::new(recognizer.line(&crop)?);
        let text = line.trim();
        if !text.is_empty() {
            if !result.is_empty() {
                result.push('\n');
            }
            result.push_str(text);
            if result.len() > TILE_BYTES / 4 {
                return None;
            }
        }
    }
    Some(result)
}

pub fn worker(model: &Path) -> Option<()> {
    let tile = tile(bounded(io::stdin().lock(), TILE_BYTES + 32)?)?;
    let text = recognize(model, &tile)?;
    io::stdout().lock().write_all(text.as_bytes()).ok()
}

pub fn read(model: &Path, image: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use clip_platform::{OcrEngine, ocr::LocalModel};
    let bytes = file(image, 64 * 1024 * 1024).ok_or("Invalid or oversized image")?;
    let picture = clip_store::media::decode_image(&bytes, Some(clip_platform::ocr::MAX_EDGE))?;
    let mut engine = if model == Path::new("builtin") {
        LocalModel::builtin()?
    } else {
        LocalModel::open(&std::path::absolute(model)?)?
    };
    let text = Zeroizing::new(engine.recognize(picture.pixels)?);
    writeln!(io::stdout().lock(), "{}", text.as_str())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctc_collapses_runs_and_preserves_repeats_after_blank() {
        let names = labels("\u{feff}中\r\nA\n").unwrap();
        let scores = [1, 1, 0, 1, 3, 3, 2]
            .into_iter()
            .flat_map(|i| (0..4).map(move |j| f32::from(i == j)))
            .collect::<Vec<_>>();
        assert_eq!(decode(&scores, 4, &names, &[]).as_deref(), Some("中中 A"));
        assert_eq!(labels("　\n ").unwrap(), ["", "　", " "]);
        assert!(decode(&scores, 2, &names, &[]).is_none());
        assert!(decode(&[0., f32::NAN, 1.], 3, &names, &[]).is_none());
        assert!(labels("x\n\ny").is_none());
    }

    #[test]
    fn a_wide_white_gutter_separates_table_cells_even_without_space_classes() {
        let image = GrayImage::from_fn(60, 20, |x, _| {
            image::Luma([if (10..50).contains(&x) { 255 } else { 0 }])
        });
        let gaps = gutters(&image, 60, 3);
        assert_eq!(gaps, [1]);
        let scores = [0., 1., 0., 1., 0., 0., 0., 0., 1.];
        assert_eq!(
            decode(&scores, 3, &["", "7", "26.45"], &gaps).as_deref(),
            Some("7\t26.45")
        );
    }

    #[test]
    fn malformed_or_oversized_input_never_reaches_inference() {
        for sample in [
            b"P5\n999999 2\n255\n".as_slice(),
            b"P5\n2 1\n255\na",
            b"P5\n1 1\n255\nab",
        ] {
            assert!(tile(sample.to_vec()).is_none());
        }
        assert_eq!(tile(b"P5\n1 1\n255\na".to_vec()).unwrap().as_raw(), b"a");
    }
}
