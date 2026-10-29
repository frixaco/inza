//! The bundled OpenType MATH font: metrics, MATH constants, and glyph
//! stretching (variants and assemblies).

use std::sync::OnceLock;

use rustybuzz::ttf_parser::{GlyphId, math};

pub(crate) static FONT_DATA: &[u8] = include_bytes!("../fonts/STIXTwoMath-Regular.otf");

/// MATH table constants in font units.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Constants {
    pub script_percent_scale_down: f32,
    pub script_script_percent_scale_down: f32,
    pub display_operator_min_height: f32,
    pub axis_height: f32,
    pub accent_base_height: f32,
    pub subscript_shift_down: f32,
    pub subscript_top_max: f32,
    pub subscript_baseline_drop_min: f32,
    pub superscript_shift_up: f32,
    pub superscript_shift_up_cramped: f32,
    pub superscript_bottom_min: f32,
    pub superscript_baseline_drop_max: f32,
    pub sub_superscript_gap_min: f32,
    pub superscript_bottom_max_with_subscript: f32,
    pub space_after_script: f32,
    pub upper_limit_gap_min: f32,
    pub upper_limit_baseline_rise_min: f32,
    pub lower_limit_gap_min: f32,
    pub lower_limit_baseline_drop_min: f32,
    pub stretch_stack_top_shift_up: f32,
    pub stretch_stack_bottom_shift_down: f32,
    pub stretch_stack_gap_above_min: f32,
    pub stretch_stack_gap_below_min: f32,
    pub fraction_numerator_shift_up: f32,
    pub fraction_numerator_display_style_shift_up: f32,
    pub fraction_denominator_shift_down: f32,
    pub fraction_denominator_display_style_shift_down: f32,
    pub fraction_numerator_gap_min: f32,
    pub fraction_num_display_style_gap_min: f32,
    pub fraction_rule_thickness: f32,
    pub fraction_denominator_gap_min: f32,
    pub fraction_denom_display_style_gap_min: f32,
    pub overbar_vertical_gap: f32,
    pub overbar_extra_ascender: f32,
    pub underbar_vertical_gap: f32,
    pub underbar_extra_descender: f32,
    pub radical_vertical_gap: f32,
    pub radical_display_style_vertical_gap: f32,
    pub radical_rule_thickness: f32,
    pub radical_extra_ascender: f32,
    pub radical_kern_before_degree: f32,
    pub radical_kern_after_degree: f32,
    pub radical_degree_bottom_raise_percent: f32,
    pub min_connector_overlap: f32,
    pub x_height: f32,
}

pub(crate) struct Font {
    pub face: rustybuzz::Face<'static>,
    pub upem: f32,
    pub c: Constants,
}

static FONT: OnceLock<Font> = OnceLock::new();

pub(crate) fn font() -> &'static Font {
    FONT.get_or_init(|| {
        let face = rustybuzz::Face::from_slice(FONT_DATA, 0).expect("bundled font parses");
        let upem = face.units_per_em() as f32;
        let mut c = Constants::default();
        let table = face.tables().math;
        if let Some(k) = table.and_then(|m| m.constants) {
            let v = |m: math::MathValue| f32::from(m.value);
            c = Constants {
                script_percent_scale_down: f32::from(k.script_percent_scale_down()),
                script_script_percent_scale_down: f32::from(k.script_script_percent_scale_down()),
                display_operator_min_height: f32::from(k.display_operator_min_height()),
                axis_height: v(k.axis_height()),
                accent_base_height: v(k.accent_base_height()),
                subscript_shift_down: v(k.subscript_shift_down()),
                subscript_top_max: v(k.subscript_top_max()),
                subscript_baseline_drop_min: v(k.subscript_baseline_drop_min()),
                superscript_shift_up: v(k.superscript_shift_up()),
                superscript_shift_up_cramped: v(k.superscript_shift_up_cramped()),
                superscript_bottom_min: v(k.superscript_bottom_min()),
                superscript_baseline_drop_max: v(k.superscript_baseline_drop_max()),
                sub_superscript_gap_min: v(k.sub_superscript_gap_min()),
                superscript_bottom_max_with_subscript: v(k.superscript_bottom_max_with_subscript()),
                space_after_script: v(k.space_after_script()),
                upper_limit_gap_min: v(k.upper_limit_gap_min()),
                upper_limit_baseline_rise_min: v(k.upper_limit_baseline_rise_min()),
                lower_limit_gap_min: v(k.lower_limit_gap_min()),
                lower_limit_baseline_drop_min: v(k.lower_limit_baseline_drop_min()),
                stretch_stack_top_shift_up: v(k.stretch_stack_top_shift_up()),
                stretch_stack_bottom_shift_down: v(k.stretch_stack_bottom_shift_down()),
                stretch_stack_gap_above_min: v(k.stretch_stack_gap_above_min()),
                stretch_stack_gap_below_min: v(k.stretch_stack_gap_below_min()),
                fraction_numerator_shift_up: v(k.fraction_numerator_shift_up()),
                fraction_numerator_display_style_shift_up: v(
                    k.fraction_numerator_display_style_shift_up()
                ),
                fraction_denominator_shift_down: v(k.fraction_denominator_shift_down()),
                fraction_denominator_display_style_shift_down: v(
                    k.fraction_denominator_display_style_shift_down()
                ),
                fraction_numerator_gap_min: v(k.fraction_numerator_gap_min()),
                fraction_num_display_style_gap_min: v(k.fraction_num_display_style_gap_min()),
                fraction_rule_thickness: v(k.fraction_rule_thickness()),
                fraction_denominator_gap_min: v(k.fraction_denominator_gap_min()),
                fraction_denom_display_style_gap_min: v(k.fraction_denom_display_style_gap_min()),
                overbar_vertical_gap: v(k.overbar_vertical_gap()),
                overbar_extra_ascender: v(k.overbar_extra_ascender()),
                underbar_vertical_gap: v(k.underbar_vertical_gap()),
                underbar_extra_descender: v(k.underbar_extra_descender()),
                radical_vertical_gap: v(k.radical_vertical_gap()),
                radical_display_style_vertical_gap: v(k.radical_display_style_vertical_gap()),
                radical_rule_thickness: v(k.radical_rule_thickness()),
                radical_extra_ascender: v(k.radical_extra_ascender()),
                radical_kern_before_degree: v(k.radical_kern_before_degree()),
                radical_kern_after_degree: v(k.radical_kern_after_degree()),
                radical_degree_bottom_raise_percent: f32::from(
                    k.radical_degree_bottom_raise_percent(),
                ),
                min_connector_overlap: 0.0,
                x_height: 0.0,
            };
        }
        c.min_connector_overlap = table
            .and_then(|m| m.variants)
            .map_or(0.0, |v| f32::from(v.min_connector_overlap));
        c.x_height = face.x_height().map_or(upem * 0.45, f32::from);
        Font { face, upem, c }
    })
}

/// Ink bounds of a glyph in font units, y up.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Ink {
    pub x_min: f32,
    pub y_min: f32,
    pub x_max: f32,
    pub y_max: f32,
}

/// One glyph of a stretched operator, in font units relative to the start of
/// the construction: for vertical stretching `offset` is where the bottom of
/// the glyph's ink goes; for horizontal stretching it is the glyph origin.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Part {
    pub glyph: u16,
    pub offset: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct Stretched {
    pub parts: Vec<Part>,
    /// Size along the stretch axis, font units.
    pub size: f32,
    pub italic: f32,
    /// A single variant glyph rather than an assembly.
    pub single: bool,
}

/// Most extender repeats in one assembly; bounds the work for absurd sizes.
const MAX_REPEATS: usize = 400;

impl Font {
    pub(crate) fn glyph(&self, c: char) -> Option<u16> {
        self.face.glyph_index(c).map(|g| g.0).filter(|&g| g != 0)
    }

    pub(crate) fn advance(&self, g: u16) -> f32 {
        self.face
            .glyph_hor_advance(GlyphId(g))
            .map_or(0.0, f32::from)
    }

    pub(crate) fn ink(&self, g: u16) -> Option<Ink> {
        self.face.glyph_bounding_box(GlyphId(g)).map(|r| Ink {
            x_min: f32::from(r.x_min),
            y_min: f32::from(r.y_min),
            x_max: f32::from(r.x_max),
            y_max: f32::from(r.y_max),
        })
    }

    fn glyph_info(&self) -> Option<math::GlyphInfo<'static>> {
        self.face.tables().math.and_then(|m| m.glyph_info)
    }

    pub(crate) fn italic(&self, g: u16) -> f32 {
        self.glyph_info()
            .and_then(|i| i.italic_corrections)
            .and_then(|t| t.get(GlyphId(g)))
            .map_or(0.0, |v| f32::from(v.value))
    }

    pub(crate) fn top_accent(&self, g: u16) -> Option<f32> {
        self.glyph_info()
            .and_then(|i| i.top_accent_attachments)
            .and_then(|t| t.get(GlyphId(g)))
            .map(|v| f32::from(v.value))
    }

    fn construction(&self, g: u16, vertical: bool) -> Option<math::GlyphConstruction<'static>> {
        let v = self.face.tables().math.and_then(|m| m.variants)?;
        let set = if vertical {
            v.vertical_constructions
        } else {
            v.horizontal_constructions
        };
        set.get(GlyphId(g))
    }

    pub(crate) fn can_stretch(&self, g: u16, vertical: bool) -> bool {
        self.construction(g, vertical).is_some()
    }

    /// Natural size of a glyph along an axis, comparable with variant sizes.
    pub(crate) fn natural(&self, g: u16, vertical: bool) -> f32 {
        if vertical {
            self.ink(g).map_or(0.0, |i| i.y_max - i.y_min)
        } else {
            self.advance(g)
        }
    }

    /// Picks the smallest variant at least `target` font units long along the
    /// axis, or builds an assembly. Falls back to the largest variant.
    pub(crate) fn stretch(&self, g: u16, target: f32, vertical: bool) -> Option<Stretched> {
        let cons = self.construction(g, vertical)?;
        let target = if target.is_finite() {
            target.max(0.0)
        } else {
            0.0
        };
        let mut largest = None;
        for v in cons.variants {
            let size = f32::from(v.advance_measurement);
            let gid = v.variant_glyph.0;
            largest = Some((gid, size));
            if size >= target {
                return Some(self.single(gid, size));
            }
        }
        if let Some(s) = cons.assembly.and_then(|asm| self.assemble(&asm, target)) {
            return Some(s);
        }
        largest.map(|(gid, size)| self.single(gid, size))
    }

    fn single(&self, gid: u16, size: f32) -> Stretched {
        Stretched {
            parts: vec![Part {
                glyph: gid,
                offset: 0.0,
            }],
            size,
            italic: self.italic(gid),
            single: true,
        }
    }

    fn assemble(&self, asm: &math::GlyphAssembly, target: f32) -> Option<Stretched> {
        let parts: Vec<math::GlyphPart> = asm.parts.into_iter().collect();
        if parts.is_empty() {
            return None;
        }
        let min_overlap = self.c.min_connector_overlap;
        let has_ext = parts.iter().any(|p| p.part_flags.extender());
        // The longest assembly with `repeats` copies of each extender,
        // computed without building it: building each candidate made one
        // stretch quadratic in MAX_REPEATS.
        let advance = |ext: bool| -> (usize, f32) {
            let mine = parts.iter().filter(|p| p.part_flags.extender() == ext);
            (
                mine.clone().count(),
                mine.map(|p| f32::from(p.full_advance)).sum(),
            )
        };
        let (fixed_count, fixed_sum) = advance(false);
        let (ext_count, ext_sum) = advance(true);
        let longest = |repeats: usize| {
            let len = fixed_count + repeats * ext_count;
            fixed_sum + repeats as f32 * ext_sum - min_overlap * len.saturating_sub(1) as f32
        };
        let mut repeats = 0;
        while longest(repeats) < target && has_ext && repeats < MAX_REPEATS {
            repeats += 1;
        }
        let expanded: Vec<math::GlyphPart> = parts
            .iter()
            .flat_map(|p| {
                let n = if p.part_flags.extender() { repeats } else { 1 };
                std::iter::repeat_n(*p, n)
            })
            .collect();
        if expanded.is_empty() {
            return None;
        }
        let n = expanded.len();
        let sum: f32 = expanded.iter().map(|p| f32::from(p.full_advance)).sum();
        let overlap = if n > 1 {
            let max_overlap = expanded
                .windows(2)
                .map(|w| f32::from(w[0].end_connector_length.min(w[1].start_connector_length)))
                .fold(f32::INFINITY, f32::min)
                .max(min_overlap);
            ((sum - target) / (n - 1) as f32).clamp(min_overlap, max_overlap)
        } else {
            0.0
        };
        let mut pos = 0.0;
        let mut out = Vec::with_capacity(n);
        for p in &expanded {
            out.push(Part {
                glyph: p.glyph_id.0,
                offset: pos,
            });
            pos += f32::from(p.full_advance) - overlap;
        }
        Some(Stretched {
            parts: out,
            size: sum - overlap * (n - 1) as f32,
            italic: f32::from(asm.italics_correction.value),
            single: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_has_math_table() {
        let f = font();
        assert_eq!(f.upem, 1000.0);
        assert!(f.c.axis_height > 0.0);
        assert!(f.c.fraction_rule_thickness > 0.0);
        assert!(f.c.script_percent_scale_down > 50.0);
    }

    #[test]
    fn paren_stretches_to_target() {
        let f = font();
        let g = f.glyph('(').unwrap();
        for target in [500.0, 1500.0, 3000.0, 8000.0, 20000.0] {
            let s = f.stretch(g, target, true).unwrap();
            assert!(s.size >= target - 0.01, "{target} -> {}", s.size);
        }
    }
}
