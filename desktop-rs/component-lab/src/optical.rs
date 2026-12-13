//! Measure complete marks using the known layout of each lab specimen.
//! An arbitrary vertical cut can split a word before its descender or
//! combine the top of a key with a divider in a different row.
use serde::Serialize;

#[derive(Debug, Serialize, Clone)]
pub(super) struct Band {
    pub name: String,
    pub left_px: u32,
    pub right_px: u32,
    pub top_px: u32,
    pub bottom_px: u32,
    pub center_y_px: f32,
    pub reference_y_px: f32,
    pub offset_from_box_center_dp: f32,
    pub offset_from_reference_dp: f32,
}

/// Inclusive physical coordinates.
#[derive(Clone, Copy)]
pub(super) struct Area {
    pub l: u32,
    pub t: u32,
    pub r: u32,
    pub b: u32,
}

impl Area {
    fn cy(self) -> f32 {
        (self.t as f32 + self.b as f32) / 2.
    }

    fn cx(self) -> f32 {
        (self.l as f32 + self.r as f32) / 2.
    }

    fn width(self) -> u32 {
        self.r - self.l + 1
    }

    fn height(self) -> u32 {
        self.b - self.t + 1
    }

    fn inset(self, n: u32) -> Option<Self> {
        (self.width() > n * 2 && self.height() > n * 2).then(|| Self {
            l: self.l + n,
            r: self.r - n,
            t: self.t + n,
            b: self.b - n,
        })
    }
}

pub(super) struct Measure<F> {
    pub frame: Area,
    pub scale: f32,
    pub ink: F,
}

type Verdict = Result<Vec<Band>, &'static str>;

impl<F: Fn(u32, u32) -> bool> Measure<F> {
    pub fn band(&self, name: &str, area: Area, reference: f32) -> Band {
        Band {
            name: name.to_owned(),
            left_px: area.l,
            right_px: area.r,
            top_px: area.t,
            bottom_px: area.b,
            center_y_px: area.cy(),
            reference_y_px: reference,
            offset_from_box_center_dp: (area.cy() - self.frame.cy()) / self.scale,
            offset_from_reference_dp: (area.cy() - reference) / self.scale,
        }
    }

    fn bounds(&self, a: Area) -> Option<Area> {
        let mut hits = (a.t..=a.b)
            .flat_map(|y| (a.l..=a.r).filter_map(move |x| (self.ink)(x, y).then_some((x, y))));
        let (x, y) = hits.next()?;
        Some(hits.fold(
            Area {
                l: x,
                r: x,
                t: y,
                b: y,
            },
            |v, (x, y)| Area {
                l: v.l.min(x),
                r: v.r.max(x),
                t: v.t,
                b: y,
            },
        ))
    }

    /// Split at the widest empty gutter. A narrow gap within a word
    /// does not certify a separate key, status mark or icon.
    fn split(&self, area: Area) -> Result<(Area, Area), &'static str> {
        let mut last = area.l;
        let mut best = (0, area.l, area.l);
        for x in area.l..=area.r {
            if (area.t..=area.b).any(|y| (self.ink)(x, y)) {
                let gap = x.saturating_sub(last + 1);
                if gap > best.0 {
                    best = (gap, last, x);
                }
                last = x;
            }
        }
        if (best.0 as f32) < self.scale * 3. {
            return Err("expected two marks separated by a clear gutter");
        }
        let left = self
            .bounds(Area { r: best.1, ..area })
            .ok_or("missing left mark")?;
        let right = self
            .bounds(Area { l: best.2, ..area })
            .ok_or("missing right mark")?;
        Ok((left, right))
    }

    fn pair(&self, name: &str, content: Area) -> Verdict {
        let (mark, label) = self.split(content)?;
        if mark.width() as f32 > 16. * self.scale
            || (mark.width() as f32) < 2. * self.scale
            || (label.width() as f32) < 12. * self.scale
        {
            return Err("missing or split leading mark and caption");
        }
        Ok(vec![
            self.band(name, mark, self.frame.cy()),
            self.band("label", label, self.frame.cy()),
        ])
    }

    fn rim(&self, k: Area) -> bool {
        let wide = |y| (k.l..=k.r).filter(|&x| (self.ink)(x, y)).count() * 2 >= k.width() as usize;
        let tall = |x| (k.t..=k.b).filter(|&y| (self.ink)(x, y)).count() * 2 >= k.height() as usize;
        wide(k.t) && wide(k.b) && tall(k.l) && tall(k.r)
    }

    fn card(&self, content: Area) -> Verdict {
        // Three rows: the whole header (title and key), a hairline, then text.
        let mut runs: Vec<Area> = Vec::new();
        for y in content.t..=content.b {
            if !(content.l..=content.r).any(|x| (self.ink)(x, y)) {
                continue;
            }
            if let Some(row) = runs.last_mut().filter(|r| r.b + 1 == y) {
                row.b = y;
            } else {
                runs.push(Area {
                    t: y,
                    b: y,
                    ..content
                });
            }
        }
        let &[header, rule, body] = runs.as_slice() else {
            return Err("expected distinct header, rule and body rows");
        };
        let (title, key) = self.split(header)?;
        let line = self.bounds(rule).ok_or("missing divider")?;
        let body = self.bounds(body).ok_or("missing card body")?;
        if line.height() as f32 > 2. * self.scale
            || !(line.l..=line.r).all(|x| (self.ink)(x, line.cy().round() as u32))
            // The card uses Space.large on both sides, even when narrow.
            // A percentage of the overall width would reject a correct
            // compact card and accept too much inset on a wide one.
            || [line.l.abs_diff(self.frame.l), line.r.abs_diff(self.frame.r)]
                .into_iter()
                .any(|px| (px as f32 / self.scale - 16.).abs() > 1.25)
        {
            return Err("expected one continuous inset rule");
        }
        if [
            title.l.abs_diff(line.l),
            body.l.abs_diff(line.l),
            key.r.abs_diff(line.r),
        ]
        .into_iter()
        .any(|d| d as f32 / self.scale > 2.5)
        {
            return Err("card content and divider insets disagree");
        }
        if !self.rim(key) {
            return Err("incomplete key frame");
        }
        let digit = key
            .inset((2. * self.scale).ceil() as u32)
            .and_then(|k| self.bounds(k))
            .ok_or("missing key digit")?;
        if (digit.cx() - key.cx()).abs() > 1.25 * self.scale {
            return Err("key digit is not centered horizontally");
        }
        // The heading and key share a line, the digit sits in the key,
        // and the two lines balance on either side of the central rule.
        let middle = self.frame.cy();
        Ok(vec![
            self.band("title", title, key.cy()),
            self.band("key", key, title.cy()),
            self.band("digit", digit, key.cy()),
            self.band("divider", line, middle),
            self.band("body", body, 2. * middle - title.cy()),
        ])
    }

    // The typing indicator is transparent. Read its complete silhouette,
    // including the outer halves of the last dot and of the leading text.
    fn typing(&self, slices: &[Band]) -> Verdict {
        let f = self.frame;
        let mut columns: Vec<Area> = Vec::new();
        for x in f.l..=f.r {
            let Some(column) = self.bounds(Area { l: x, r: x, ..f }) else {
                continue;
            };
            if let Some(last) = columns.last_mut().filter(|c| c.r + 1 == x) {
                last.r = x;
                last.t = last.t.min(column.t);
                last.b = last.b.max(column.b);
            } else {
                columns.push(column);
            }
        }
        let [caption @ .., a, b, c] = columns.as_slice() else {
            return Err("missing typing dots");
        };
        let Some(last) = caption.last() else {
            return Err("missing typing label");
        };
        let dots = [*a, *b, *c];
        let close = |pixels: f32, expected: f32| (pixels / self.scale - expected).abs() <= 1.25;
        if !dots
            .iter()
            .all(|d| close(d.width() as f32, 6.) && close(d.height() as f32, 6.))
            || !dots
                .windows(2)
                .all(|pair| close(pair[1].cx() - pair[0].cx(), 12.))
        {
            return Err("typing requires three equal, evenly separated dots");
        }
        let mut bands = slices.to_vec();
        let label = self
            .bounds(Area { r: last.r, ..f })
            .ok_or("missing typing label")?;
        bands.push(self.band("caption", label, f.cy()));
        for (name, dot) in ["first", "second", "third"].into_iter().zip(dots) {
            bands.push(self.band(name, dot, f.cy()));
        }
        Ok(bands)
    }

    pub fn roles(&self, story: &str, content: Area, slices: &[Band]) -> Verdict {
        match story {
            "working-pill" | "working-pill-shimmer" if slices.len() != 3 => {
                Err("working row requires icon, title and details")
            }
            "typing-indicator" => self.typing(slices),
            "status-pill" | "kit-badge" => self.pair("dot", content),
            "kit-chip" => self.pair("key", content),
            "kit-icon-text-button" => self.pair("icon", content),
            "kit-card" => self.card(content),
            "text-button" | "kit-chip-solid" => {
                Ok(vec![self.band("label", content, self.frame.cy())])
            }
            _ => Ok(slices.to_vec()),
        }
    }
}
