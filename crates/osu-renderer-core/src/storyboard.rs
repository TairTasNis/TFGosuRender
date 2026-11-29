use crate::beatmap::{parse_csv_event_fields, resolve_asset_path};
use crate::gpu::{AtlasRegion, GpuContext, SpriteInstance};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Layer {
    Background,
    Fail,
    Pass,
    Foreground,
    Overlay,
}

#[derive(Debug, Clone, Copy)]
enum Property {
    X,
    Y,
    Opacity,
    Scale,
    ScaleX,
    ScaleY,
    Rotation,
    Red,
    Green,
    Blue,
    Additive,
    FlipX,
    FlipY,
}

#[derive(Debug, Clone, Copy)]
struct Command {
    start: f64,
    end: f64,
    from: f32,
    to: f32,
    easing: u8,
    step: bool,
}

impl Command {
    fn value(self, time: f64) -> f32 {
        if time >= self.end {
            self.to
        } else if self.step || time <= self.start {
            self.from
        } else {
            let progress = ((time - self.start) / (self.end - self.start)) as f32;
            self.from + (self.to - self.from) * ease(self.easing, progress)
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Tracks([Vec<Command>; 13]);

impl Tracks {
    fn add(&mut self, fields: &[String]) -> Option<()> {
        use Property::*;
        let start = number(fields.get(2)?)?;
        let end = match fields.get(3)?.as_str() {
            "" => start,
            value => number(value)?,
        }
        .max(start);
        let easing = fields.get(1)?.parse().ok()?;
        let parameter = fields[0] == "P";
        let properties: &[Property] = match fields[0].as_str() {
            "M" => &[X, Y],
            "MX" => &[X],
            "MY" => &[Y],
            "F" => &[Opacity],
            "S" => &[Scale],
            "V" => &[ScaleX, ScaleY],
            "R" => &[Rotation],
            "C" => &[Red, Green, Blue],
            "P" => match fields.get(4)?.as_str() {
                "A" => &[Additive],
                "H" => &[FlipX],
                "V" => &[FlipY],
                _ => return None,
            },
            _ => return None,
        };
        let mut commands = Vec::with_capacity(properties.len());
        for (index, &property) in properties.iter().enumerate() {
            let (from, to) = if parameter {
                (1.0, f32::from(end == start))
            } else {
                let from = number(fields.get(4 + index)?)? as f32;
                let to = fields
                    .get(4 + properties.len() + index)
                    .and_then(|value| number(value))
                    .map_or(from, |value| value as f32);
                (from, to)
            };
            commands.push((
                property,
                Command {
                    start,
                    end,
                    from,
                    to,
                    easing,
                    step: parameter,
                },
            ));
        }
        for (property, command) in commands {
            self.0[property as usize].push(command);
        }
        Some(())
    }

    fn finish(&mut self) -> Option<(f64, f64)> {
        for track in &mut self.0 {
            track.sort_by(|a, b| a.start.total_cmp(&b.start));
        }
        let start = self
            .0
            .iter()
            .filter_map(|t| t.first())
            .map(|c| c.start)
            .reduce(f64::min)?;
        let end = self.0.iter().flatten().map(|c| c.end).reduce(f64::max)?;
        Some((start, end))
    }

    fn command(&self, property: Property, time: f64) -> Option<&Command> {
        let track = &self.0[property as usize];
        let index = track.partition_point(|command| command.start <= time);
        track.get(index.saturating_sub(1))
    }
}

#[derive(Debug, Clone)]
struct CommandLoop {
    offset: f64,
    count: u32,
    period: f64,
    tracks: Tracks,
}

impl CommandLoop {
    fn command(&self, property: Property, time: f64) -> Option<(&Command, f64)> {
        let mut iteration = if self.period > 0.0 {
            ((time - self.offset) / self.period)
                .floor()
                .clamp(0.0, f64::from(self.count - 1))
        } else {
            0.0
        };
        let mut offset = self.offset + iteration * self.period;
        let mut command = self.tracks.command(property, time - offset)?;
        if iteration > 0.0 && offset + command.start > time {
            iteration -= 1.0;
            offset = self.offset + iteration * self.period;
            command = self.tracks.command(property, time - offset)?;
        }
        Some((command, offset))
    }
}

#[derive(Debug, Clone)]
struct Animation {
    frames: u32,
    delay: f64,
    once: bool,
}

#[derive(Debug, Clone)]
struct Sprite {
    layer: Layer,
    path: String,
    origin: [f32; 2],
    position: [f32; 2],
    animation: Option<Animation>,
    tracks: Tracks,
    loops: Vec<CommandLoop>,
    start: f64,
    end: f64,
}

impl Sprite {
    fn parse(fields: &[String]) -> Option<Self> {
        let animated = match fields.first()?.as_str() {
            "Sprite" | "4" => false,
            "Animation" | "6" => true,
            _ => return None,
        };
        let layer = match fields.get(1)?.as_str() {
            "Background" | "0" => Layer::Background,
            "Fail" | "1" => Layer::Fail,
            "Pass" | "2" => Layer::Pass,
            "Foreground" | "3" => Layer::Foreground,
            "Overlay" | "4" => Layer::Overlay,
            _ => return None,
        };
        let origin = match fields.get(2)?.as_str() {
            "TopLeft" | "0" => [0.0, 0.0],
            "Centre" | "1" => [0.5, 0.5],
            "CentreLeft" | "2" => [0.0, 0.5],
            "TopRight" | "3" => [1.0, 0.0],
            "BottomCentre" | "4" => [0.5, 1.0],
            "TopCentre" | "5" => [0.5, 0.0],
            "CentreRight" | "7" => [1.0, 0.5],
            "BottomLeft" | "8" => [0.0, 1.0],
            "BottomRight" | "9" => [1.0, 1.0],
            _ => [0.0, 0.0],
        };
        let animation = if animated {
            let frames = fields.get(6)?.parse().ok()?;
            let delay = number(fields.get(7)?)?;
            if frames == 0 || delay <= 0.0 {
                return None;
            }
            Some(Animation {
                frames,
                delay,
                once: fields
                    .get(8)
                    .is_some_and(|value| matches!(value.as_str(), "LoopOnce" | "1")),
            })
        } else {
            None
        };
        Some(Self {
            layer,
            origin,
            path: fields.get(3)?.replace('\\', "/"),
            position: [
                number(fields.get(4)?)? as f32,
                number(fields.get(5)?)? as f32,
            ],
            animation,
            tracks: Tracks::default(),
            loops: Vec::new(),
            start: f64::INFINITY,
            end: f64::NEG_INFINITY,
        })
    }

    fn finish(&mut self) -> bool {
        if let Some((start, end)) = self.tracks.finish() {
            self.start = start;
            self.end = end;
        }
        self.loops.retain_mut(|group| {
            let Some((start, end)) = group.tracks.finish() else {
                return false;
            };
            group.period = end - start;
            self.start = self.start.min(group.offset + start);
            self.end = self
                .end
                .max(group.offset + end + group.period * f64::from(group.count - 1));
            true
        });
        self.start < self.end && self.start.is_finite() && self.end.is_finite()
    }

    fn value(&self, property: Property, time: f64, default: f32) -> f32 {
        let mut best = self
            .tracks
            .command(property, time)
            .map(|command| (command, 0.0));
        for group in &self.loops {
            if let Some((command, offset)) = group.command(property, time)
                && best.is_none_or(|(current, current_offset)| {
                    let start = offset + command.start;
                    let current_start = current_offset + current.start;
                    if current_start <= time {
                        start <= time && start >= current_start
                    } else {
                        start <= current_start
                    }
                })
            {
                best = Some((command, offset));
            }
        }
        best.map_or(default, |(command, offset)| {
            if command.step && time < offset + command.start {
                default
            } else {
                command.value(time - offset)
            }
        })
    }

    fn frame_path(&self, time: f64) -> Cow<'_, str> {
        let Some(animation) = &self.animation else {
            return Cow::Borrowed(&self.path);
        };
        let frame = ((time - self.start) / animation.delay).floor() as u64;
        let frame = if animation.once {
            frame.min(u64::from(animation.frames - 1))
        } else {
            frame % u64::from(animation.frames)
        };
        let name_start = self.path.rfind('/').map_or(0, |index| index + 1);
        let index = self.path[name_start..]
            .rfind('.')
            .map_or(self.path.len(), |index| name_start + index);
        Cow::Owned(format!(
            "{}{frame}{}",
            &self.path[..index],
            &self.path[index..]
        ))
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Storyboard {
    sprites: Vec<Sprite>,
    pub(crate) widescreen: bool,
    pub(crate) replaces_background: bool,
}

impl Storyboard {
    pub(crate) fn read_events(&mut self, bytes: &[u8], background_file: &str) {
        let text = String::from_utf8_lossy(bytes);
        let mut in_events = false;
        let mut in_variables = false;
        let mut variables = Vec::new();
        let mut sprite: Option<Sprite> = None;
        let mut loop_index: Option<usize> = None;
        for raw_line in text.trim_start_matches('\u{feff}').lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                in_events = line.eq_ignore_ascii_case("[Events]");
                in_variables = line.eq_ignore_ascii_case("[Variables]");
                continue;
            }
            if in_variables
                && let Some((key, value)) = line.split_once('=')
                && key.starts_with('$')
            {
                variables.push((key.trim(), value.trim()));
            }
            if !in_events {
                continue;
            }
            let depth = raw_line
                .bytes()
                .take_while(|byte| byte.is_ascii_whitespace() || *byte == b'_')
                .count();
            let event = raw_line[depth..].trim_end();
            let fields = if event.contains('$') {
                let expanded = variables
                    .iter()
                    .fold(event.to_owned(), |line, (key, value)| {
                        line.replace(key, value)
                    });
                parse_csv_event_fields(&expanded)
            } else {
                parse_csv_event_fields(event)
            };
            if depth == 0 {
                self.push_finished(sprite.take());
                sprite = Sprite::parse(&fields);
                self.replaces_background |= sprite.as_ref().is_some_and(|sprite| {
                    sprite.layer == Layer::Background
                        && sprite.path.eq_ignore_ascii_case(background_file)
                });
                loop_index = None;
            } else if let Some(sprite) = &mut sprite {
                if depth == 1 {
                    loop_index = None;
                    if fields[0] == "L" {
                        if let (Some(offset), Some(count)) = (
                            fields.get(1).and_then(|value| number(value)),
                            fields.get(2).and_then(|value| value.parse::<u32>().ok()),
                        ) {
                            loop_index = Some(sprite.loops.len());
                            sprite.loops.push(CommandLoop {
                                offset,
                                count: count.max(1),
                                period: 0.0,
                                tracks: Tracks::default(),
                            });
                        }
                    } else {
                        sprite.tracks.add(&fields);
                    }
                } else if let Some(index) = loop_index {
                    sprite.loops[index].tracks.add(&fields);
                }
            }
        }
        self.push_finished(sprite);
        self.sprites.sort_by_key(|sprite| sprite.layer);
    }

    fn push_finished(&mut self, sprite: Option<Sprite>) {
        if let Some(mut sprite) = sprite
            && sprite.finish()
        {
            self.sprites.push(sprite);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.sprites.is_empty()
    }

    pub(crate) fn draw(
        &self,
        instance: &mut StoryboardDraw<'_>,
        sprites: &mut Vec<SpriteInstance>,
        blends: &mut Vec<bool>,
        overlay: bool,
    ) {
        let scale_px = instance.gpu.render_height as f32 / 480.0;
        let center = [instance.gpu.render_width as f32 * 0.5, 240.0 * scale_px];
        let half_width = if self.widescreen {
            480.0 * 16.0 / 9.0 / 2.0
        } else {
            320.0
        };
        let clip = [
            center[0] - half_width * scale_px,
            0.0,
            center[0] + half_width * scale_px,
            2.0 * center[1],
        ];
        let time = instance.time;
        for sprite in &self.sprites {
            if (sprite.layer == Layer::Overlay) != overlay
                || (sprite.layer == Layer::Pass && !instance.passing)
                || (sprite.layer == Layer::Fail && instance.passing)
                || time < sprite.start
                || time >= sprite.end
            {
                continue;
            }
            use Property::*;
            let value = |property, default| sprite.value(property, time, default);
            let opacity = value(Opacity, 1.0);
            let alpha = if opacity > 1.0 {
                opacity.fract()
            } else {
                opacity
            };
            if alpha <= 0.0 {
                continue;
            }
            let scale = value(Scale, 1.0);
            let sx = scale * value(ScaleX, 1.0);
            let sy = scale * value(ScaleY, 1.0);
            if sx == 0.0 || sy == 0.0 {
                continue;
            }
            let path = sprite.frame_path(time);
            let Some(region) = instance.textures.get(instance.gpu, instance.dir, &path) else {
                continue;
            };
            let mut uv = region.uv_rect;
            if (sx < 0.0) ^ (value(FlipX, 0.0) > 0.0) {
                uv.swap(0, 2);
            }
            if (sy < 0.0) ^ (value(FlipY, 0.0) > 0.0) {
                uv.swap(1, 3);
            }
            let brightness = instance.brightness / 255.0;
            sprites.push(SpriteInstance {
                pos: [
                    center[0] + (value(X, sprite.position[0]) - 320.0) * scale_px,
                    value(Y, sprite.position[1]) * scale_px,
                ],
                size: [
                    region.display_width() * sx.abs() * scale_px,
                    region.display_height() * sy.abs() * scale_px,
                ],
                origin: sprite.origin,
                rotation: value(Rotation, 0.0),
                uv_rect: uv,
                color: [
                    value(Red, 255.0).clamp(0.0, 255.0) * brightness,
                    value(Green, 255.0).clamp(0.0, 255.0) * brightness,
                    value(Blue, 255.0).clamp(0.0, 255.0) * brightness,
                    alpha * instance.alpha,
                ],
                atlas_layer: region.layer,
                flags: 16,
                extra: clip,
            });
            blends.push(value(Additive, 0.0) > 0.0);
        }
    }
}

pub(crate) struct StoryboardDraw<'a> {
    pub gpu: &'a mut GpuContext,
    pub textures: &'a mut StoryboardTextures,
    pub dir: &'a Path,
    pub time: f64,
    pub passing: bool,
    pub brightness: f32,
    pub alpha: f32,
}

#[derive(Default)]
pub(crate) struct StoryboardTextures(HashMap<String, Option<AtlasRegion>>);

impl StoryboardTextures {
    fn get(&mut self, gpu: &mut GpuContext, dir: &Path, path: &str) -> Option<AtlasRegion> {
        if let Some(region) = self.0.get(path) {
            return *region;
        }
        let region = (|| {
            let path = resolve_asset_path(dir, path).or_else(|| {
                if Path::new(path).extension().is_some() {
                    return None;
                }
                [".png", ".jpg", ".jpeg", ".bmp"]
                    .iter()
                    .find_map(|ext| resolve_asset_path(dir, &format!("{path}{ext}")))
            })?;
            let image = image::open(path).ok()?.into_rgba8();
            gpu.atlas
                .upload_rgba(&gpu.queue, image.width(), image.height(), 1.0, &image)
                .ok()
        })();
        self.0.insert(path.to_owned(), region);
        region
    }
}

fn number(value: &str) -> Option<f64> {
    value.parse::<f64>().ok().filter(|value| value.is_finite())
}

fn ease(easing: u8, t: f32) -> f32 {
    use std::f32::consts::PI;
    let inverse = 1.0 - t;
    let power_in_out = |n| {
        if t < 0.5 {
            (2.0 * t).powi(n) / 2.0
        } else {
            1.0 - (2.0 * inverse).powi(n) / 2.0
        }
    };
    let in_out = |f: fn(f32) -> f32| {
        if t < 0.5 {
            f(2.0 * t) / 2.0
        } else {
            1.0 - f(2.0 * inverse) / 2.0
        }
    };
    let exponential = |t: f32| {
        if t == 0.0 {
            0.0
        } else {
            (10.0 * (t - 1.0)).exp2()
        }
    };
    let circular = |t: f32| 1.0 - (1.0 - t * t).sqrt();
    let bounce = |t: f32| {
        let (shift, base) = if t < 1.0 / 2.75 {
            (0.0, 0.0)
        } else if t < 2.0 / 2.75 {
            (1.5 / 2.75, 0.75)
        } else if t < 2.5 / 2.75 {
            (2.25 / 2.75, 0.9375)
        } else {
            (2.625 / 2.75, 0.984375)
        };
        7.5625 * (t - shift).powi(2) + base
    };
    let elastic_out =
        |t: f32, frequency: f32| 1.0 - (-10.0 * t).exp2() * (t * frequency * 2.0 * PI / 0.3).cos();
    let back = |t: f32, overshoot: f32| t * t * ((overshoot + 1.0) * t - overshoot);
    if t <= 0.0 || t >= 1.0 {
        return t;
    }
    match easing {
        1 | 4 => 1.0 - inverse * inverse,
        2 | 3 => t * t,
        5 => power_in_out(2),
        6 | 9 | 12 => t.powi(1 + i32::from(easing / 3)),
        7 | 10 | 13 => 1.0 - inverse.powi(1 + i32::from(easing / 3)),
        8 | 11 | 14 => power_in_out(1 + i32::from(easing / 3)),
        15 => 1.0 - (t * PI / 2.0).cos(),
        16 => (t * PI / 2.0).sin(),
        17 => (1.0 - (t * PI).cos()) / 2.0,
        18 => exponential(t),
        19 => 1.0 - exponential(inverse),
        20 => in_out(exponential),
        21 => circular(t),
        22 => (1.0 - inverse * inverse).sqrt(),
        23 => in_out(circular),
        24 => 1.0 - elastic_out(inverse, 1.0),
        25 => elastic_out(t, 1.0),
        26 => elastic_out(t, 0.5),
        27 => elastic_out(t, 0.25),
        28 if t < 0.5 => (1.0 - elastic_out(2.0 * inverse - 1.0, 2.0 / 3.0)) / 2.0,
        28 => (1.0 + elastic_out(2.0 * t - 1.0, 2.0 / 3.0)) / 2.0,
        29 => back(t, 1.70158),
        30 => 1.0 - back(inverse, 1.70158),
        31 if t < 0.5 => back(2.0 * t, 2.59491) / 2.0,
        31 => 1.0 - back(2.0 * inverse, 2.59491) / 2.0,
        32 => 1.0 - bounce(inverse),
        33 => bounce(t),
        34 if t < 0.5 => (1.0 - bounce(1.0 - 2.0 * t)) / 2.0,
        34 => (1.0 + bounce(2.0 * t - 1.0)) / 2.0,
        _ => t,
    }
}

#[cfg(test)]
mod tests {
    use super::{Layer, Property, Storyboard};

    #[test]
    fn storyboard_commands_follow_beatmap_time() {
        let mut storyboard = Storyboard::default();
        storyboard.read_events(
            br#"[Events]
Sprite,Background,Centre,"bg.jpg",320,240
 F,0,0,,0
Sprite,Foreground,Centre,"inline.png",320,240
 F,0,500,1500,1
[HitObjects]
"#,
            "bg.jpg",
        );
        storyboard.read_events(
            br#"[Variables]
$path=sb\frame.jpg
[Events]
Animation,Foreground,Centre,"$path",0,240,3,50,LoopForever
 M,0,100,300,200,240,400,240
 P,0,200,400,A
 L,100,3
  F,0,0,100,1,0
"#,
            "bg.jpg",
        );

        assert!(storyboard.replaces_background);
        assert_eq!(storyboard.sprites.len(), 2);
        let sprite = &storyboard.sprites[1];
        assert_eq!(sprite.layer, Layer::Foreground);
        assert_eq!((sprite.start, sprite.end), (100.0, 400.0));
        assert_eq!(sprite.frame_path(160.0), "sb/frame1.jpg");
        assert_eq!(sprite.frame_path(260.0), "sb/frame0.jpg");
        assert_eq!(sprite.value(Property::X, 200.0, 0.0), 300.0);
        assert_eq!(sprite.value(Property::Opacity, 250.0, 1.0), 0.5);
        assert_eq!(sprite.value(Property::Additive, 150.0, 0.0), 0.0);
        assert_eq!(sprite.value(Property::Additive, 250.0, 0.0), 1.0);
        assert_eq!(sprite.value(Property::Additive, 400.0, 0.0), 0.0);
    }
}
