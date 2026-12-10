// src/svg_smooth.rs

//! Write out the smooth curves that follow a curve of the other kind.
//!
//! A smooth curve (`S`, `T`) takes its first control point from the curve before it. SVG mirrors
//! that point only when the curve before is of the same kind: `C` or `S` for `S`, and `Q` or `T`
//! for `T`. After any other command, the control point is the current point.
//!
//! oxvg breaks this rule in two ways. It writes an `S` after a `Q`, or a `T` after a `C`, to mirror
//! the control point of the curve before. It also reads a `T` after a `C` in the source that way.
//!
//! So the source is fixed first with the SVG rule, and oxvg then gets no such curve to read. After
//! each oxvg run, such a curve can only be one that oxvg wrote, and it is fixed with the rule of
//! oxvg. Each fixed curve is written as a full `C` or `Q`.

use anyhow::Result;
use oxvg_path::{Path, command::Data, parser::Parse as _};

use crate::svg_path::map_paths;

/// Where the first control point of a mixed smooth curve comes from.
#[derive(Clone, Copy)]
pub enum Rule {
	/// The current point, as SVG says.
	Svg,
	/// The control point of the curve before, mirrored, as oxvg writes it.
	Oxvg,
}

/// Write out the mixed smooth curves of every `d` in `src`.
pub fn expand(src: &str, rule: Rule) -> Result<String> {
	return map_paths(src, |data| return expand_d(data, rule));
}

/// The kind of the curve before, and its last control point.
#[derive(Clone, Copy)]
enum Last {
	/// No curve, or a line, a move, an arc, or a close.
	None,
	/// A `C` or `S`, and its second control point.
	Cubic([f64; 2]),
	/// A `Q` or `T`, and its control point.
	Quad([f64; 2]),
}

/// One `d` with its mixed smooth curves written out. A `d` with none, or that does not parse, stays
/// as it is.
fn expand_d(data: &str, rule: Rule) -> String {
	let Ok(mut path) = Path::parse_string(data) else {
		return data.to_owned();
	};
	let mut found = false;
	// A command after a changed one must name its letter, since the letter before is new.
	let mut name_next = false;
	let mut at = [0.0, 0.0];
	let mut start = at;
	let mut last = Last::None;

	for entry in &mut path.0 {
		if name_next && let Data::Implicit(inner) = entry {
			*entry = (**inner).clone();
		}
		name_next = false;

		let command = entry.as_explicit().clone();
		let base = if command.is_by() { at } else { [0.0, 0.0] };
		let point = |x: f64, y: f64| return [base[0] + x, base[1] + y];
		// The control point of a mixed smooth curve, for `rule`.
		let mixed = |last: Last| match (rule, last) {
			(Rule::Oxvg, Last::Cubic(control) | Last::Quad(control)) => {
				return mirror(control, at);
			}
			_ => return at,
		};

		match command {
			Data::MoveTo([x, y]) | Data::MoveBy([x, y]) => {
				at = point(x, y);
				start = at;
				last = Last::None;
			}
			Data::LineTo([x, y])
			| Data::LineBy([x, y])
			| Data::ArcTo([.., x, y])
			| Data::ArcBy([.., x, y]) => {
				at = point(x, y);
				last = Last::None;
			}
			Data::HorizontalLineTo([x]) | Data::HorizontalLineBy([x]) => {
				at[0] = base[0] + x;
				last = Last::None;
			}
			Data::VerticalLineTo([y]) | Data::VerticalLineBy([y]) => {
				at[1] = base[1] + y;
				last = Last::None;
			}
			Data::CubicBezierTo([_, _, x2, y2, x, y])
			| Data::CubicBezierBy([_, _, x2, y2, x, y]) => {
				last = Last::Cubic(point(x2, y2));
				at = point(x, y);
			}
			Data::SmoothBezierTo([x2, y2, x, y]) | Data::SmoothBezierBy([x2, y2, x, y]) => {
				// After no curve, both rules take the current point.
				if matches!(last, Last::Quad(_)) {
					let [x1, y1] = mixed(last);
					let args = [x1 - base[0], y1 - base[1], x2, y2, x, y];
					*entry = if command.is_by() {
						Data::CubicBezierBy(args)
					} else {
						Data::CubicBezierTo(args)
					};
					found = true;
					name_next = true;
				}
				last = Last::Cubic(point(x2, y2));
				at = point(x, y);
			}
			Data::QuadraticBezierTo([x1, y1, x, y]) | Data::QuadraticBezierBy([x1, y1, x, y]) => {
				last = Last::Quad(point(x1, y1));
				at = point(x, y);
			}
			Data::SmoothQuadraticBezierTo([x, y]) | Data::SmoothQuadraticBezierBy([x, y]) => {
				let control = match last {
					Last::Quad(control) => mirror(control, at),
					Last::None => at,
					Last::Cubic(_) => {
						let [x1, y1] = mixed(last);
						let args = [x1 - base[0], y1 - base[1], x, y];
						*entry = if command.is_by() {
							Data::QuadraticBezierBy(args)
						} else {
							Data::QuadraticBezierTo(args)
						};
						found = true;
						name_next = true;
						[x1, y1]
					}
				};
				last = Last::Quad(control);
				at = point(x, y);
			}
			Data::ClosePath => {
				at = start;
				last = Last::None;
			}
			Data::Implicit(_) => {}
		}
	}
	if !found {
		return data.to_owned();
	}
	return path.to_string();
}

/// `control` mirrored around `center`.
fn mirror(control: [f64; 2], center: [f64; 2]) -> [f64; 2] {
	return [2.0 * center[0] - control[0], 2.0 * center[1] - control[1]];
}

#[cfg(test)]
mod tests {
	use super::*;

	/// After a `Q`, SVG takes the current point for an `S`.
	#[test]
	fn an_s_after_a_q_uses_the_current_point() {
		assert_eq!(
			expand_d("M2 12q5-5 10 0s10 5 10 0", Rule::Svg),
			"M2 12q5-5 10 0c0 0 10 5 10 0"
		);
	}

	/// oxvg mirrors the control point of the `Q`: `q0-3 6-3` then `c6 0 6 1 6 3` is what it means.
	#[test]
	fn an_s_from_oxvg_mirrors_the_q() {
		assert_eq!(
			expand_d("M2 12q0-3 6-3s6 1 6 3", Rule::Oxvg),
			"M2 12q0-3 6-3c6 0 6 1 6 3"
		);
	}

	/// The `flame` icon: oxvg mirrors the second control point of the `C`.
	#[test]
	fn a_t_from_oxvg_mirrors_the_c() {
		let out = expand_d("M12 3c0-2-1.5-3-1.5-5T12 3Z", Rule::Oxvg);
		assert_eq!(out, "M12 3c0-2-1.5-3-1.5-5Q10.5-4 12 3Z");
	}

	/// After a `C`, SVG takes the current point for a `T`, which draws a line.
	#[test]
	fn a_t_after_a_c_uses_the_current_point() {
		assert_eq!(
			expand_d("M0 0C1 1 2 1 3 0T6 0", Rule::Svg),
			"M0 0C1 1 2 1 3 0Q3 0 6 0"
		);
	}

	/// A smooth curve after its own kind is correct, and stays.
	#[test]
	fn matching_kinds_stay() {
		for data in [
			"M0 0c1 1 2 1 3 0s2-1 3 0",
			"M0 0q1 1 3 0t3 0",
			"M0 0s1 1 2 0",
		] {
			assert_eq!(expand_d(data, Rule::Oxvg), data);
		}
	}

	/// The command after a changed one names its letter again.
	#[test]
	fn the_next_command_keeps_its_kind() {
		let out = expand_d("M0 0q1 1 2 0s1 1 2 0 1 1 2 0", Rule::Svg);
		assert_eq!(out, "M0 0q1 1 2 0c0 0 1 1 2 0s1 1 2 0");
	}
}
