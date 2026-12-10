// src/slint.rs

//! Write icons as path commands in a Slint global.
//!
//! A Slint `Path` takes one string of commands, so each icon becomes one string. The optimizer
//! keeps a `<circle>` or a `<rect>` when it is shorter than a path, so the shapes that are left are
//! written as path data here.
//!
//! Only the geometry goes into the file: the app sets the stroke, the fill, and the size. A shape
//! with its own style would lose it, so it is refused. A group could carry a transform or a style
//! too, so it is refused as well.

use anyhow::{Context as _, Result, anyhow, bail};
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use svgtypes::PointsParser;

use crate::numeric::{fmt_num, split_num_unit};
use crate::svg_path::absolute_start;

/// The properties that svgy writes for itself.
const RESERVED: [&str; 2] = ["viewbox-width", "viewbox-height"];

/// One icon: its view box and its path commands.
#[derive(Debug)]
pub struct Icon {
	/// The `viewBox` of the root, as four numbers.
	pub view_box: [f64; 4],
	/// The shapes with no fill, as one path.
	pub outline: String,
	/// The shapes with a fill, as one path. Empty unless the fills are kept.
	pub filled: String,
}

/// How to write the Slint file.
#[derive(Default)]
pub struct Layout<'a> {
	/// Write each icon as a list of paths, with a fill flag on each, and use `PascalCase` names.
	pub paths: bool,
	/// The name of the global. `None` takes it from the filename.
	pub global: Option<&'a str>,
}

/// The icon in the optimized `svg`.
///
/// With `keep_fills`, the shapes with a fill go to their own path. Otherwise, a fill is refused,
/// unless the stroke hides it.
pub fn to_icon(svg: &str, keep_fills: bool) -> Result<Icon> {
	let mut reader = Reader::from_str(svg);
	let mut view_box = None;
	let mut reach = 0.0;
	let mut root_fill = None;
	let (mut outline, mut filled) = (String::new(), String::new());

	loop {
		match reader.read_event().context("parsing SVG")? {
			Event::Eof => break,
			Event::Start(elem) if elem.local_name().into_inner() == "svg" && view_box.is_none() => {
				view_box = Some(read_view_box(&elem)?);
				reach = stroke_reach(&elem)?;
				root_fill = attribute(&elem, "fill")?;
			}
			Event::Start(elem) | Event::Empty(elem) => {
				let name = elem.local_name().into_inner();
				if view_box.is_none() {
					bail!("<{name}> is not an SVG");
				}
				let allow_fill = keep_fills
					|| largest_radius(name, &elem)?.is_some_and(|radius| return radius <= reach);
				let mut data = shape_data(name, &elem, allow_fill)?;
				if name != "path" {
					// A minus sign also splits two numbers.
					data = data.replace(" -", "-");
				}
				// SVG fills a shape black when nothing sets its fill.
				let fill = attribute(&elem, "fill")?.or_else(|| return root_fill.clone());
				let has_fill = keep_fills && fill.is_none_or(|fill| return fill.trim() != "none");
				let target = if has_fill { &mut filled } else { &mut outline };
				target.push_str(&absolute_start(&data));
			}
			Event::Text(text) if !text.as_ref().trim_ascii().is_empty() => {
				bail!("text is not supported");
			}
			_ => {}
		}
	}

	let view_box = view_box.ok_or_else(|| return anyhow!("no <svg> element"))?;
	if outline.is_empty() && filled.is_empty() {
		bail!("no shapes found");
	}
	return Ok(Icon {
		view_box,
		outline,
		filled,
	});
}

/// The `viewBox` of the root.
fn read_view_box(elem: &BytesStart) -> Result<[f64; 4]> {
	let value =
		attribute(elem, "viewBox")?.ok_or_else(|| return anyhow!("<svg> has no viewBox"))?;
	let numbers: Vec<f64> = value
		.split(|ch: char| return ch.is_ascii_whitespace() || ch == ',')
		.filter(|part| return !part.is_empty())
		.map(str::parse)
		.collect::<Result<_, _>>()
		.with_context(|| return format!("viewBox \"{value}\""))?;
	return <[f64; 4]>::try_from(numbers)
		.map_err(|_| return anyhow!("viewBox \"{value}\" is not valid"));
}

/// The attributes that only set the place and size of each shape.
fn geometry(name: &str) -> Option<&'static [&'static str]> {
	match name {
		"path" => return Some(&["d"]),
		"rect" => return Some(&["x", "y", "width", "height", "rx", "ry"]),
		"circle" => return Some(&["cx", "cy", "r"]),
		"ellipse" => return Some(&["cx", "cy", "rx", "ry"]),
		"line" => return Some(&["x1", "y1", "x2", "y2"]),
		"polyline" | "polygon" => return Some(&["points"]),
		_ => return None,
	}
}

/// How far the stroke of the root reaches on each side of a line, or 0.
///
/// Only a solid, opaque stroke with no dashes hides what is under it.
fn stroke_reach(root: &BytesStart) -> Result<f64> {
	let solid = attribute(root, "stroke")?.is_some_and(|stroke| {
		let stroke = stroke.trim();
		return stroke != "none" && !stroke.starts_with("url(");
	});
	let opaque = match attribute(root, "stroke-opacity")? {
		Some(value) => value
			.trim()
			.parse::<f64>()
			.is_ok_and(|value| return value >= 1.0),
		None => true,
	};
	let dashed =
		attribute(root, "stroke-dasharray")?.is_some_and(|value| return value.trim() != "none");
	if !solid || !opaque || dashed {
		return Ok(0.0);
	}
	return Ok(number(root, "stroke-width")?.unwrap_or(1.0) / 2.0);
}

/// The largest radius of a `<circle>` or an `<ellipse>`.
fn largest_radius(name: &str, elem: &BytesStart) -> Result<Option<f64>> {
	match name {
		"circle" => return number(elem, "r"),
		"ellipse" => {
			let radii = [number(elem, "rx")?, number(elem, "ry")?];
			return Ok(radii.into_iter().flatten().reduce(f64::max));
		}
		_ => return Ok(None),
	}
}

/// The path data of one shape.
///
/// A dot is a circle with a fill that the stroke hides, since the stroke reaches past its center.
/// The fill then changes nothing, so the caller allows it with `allow_fill`.
fn shape_data(name: &str, elem: &BytesStart, allow_fill: bool) -> Result<String> {
	let Some(allowed) = geometry(name) else {
		bail!("<{name}> is not supported");
	};
	for attr in elem.attributes() {
		let attr = attr.map_err(|err| return anyhow!("attribute: {err}"))?;
		let key = attr.key.into_inner();
		if !(allowed.contains(&key) || (key == "fill" && allow_fill)) {
			bail!("<{name}> sets `{key}`; one style per icon");
		}
	}

	let num = |key: &str| return number(elem, key);
	match name {
		"path" => return Ok(attribute(elem, "d")?.unwrap_or_default()),
		"rect" => {
			let (x, y) = (num("x")?.unwrap_or(0.0), num("y")?.unwrap_or(0.0));
			let width = num("width")?.ok_or_else(|| return anyhow!("<rect> has no width"))?;
			let height = num("height")?.ok_or_else(|| return anyhow!("<rect> has no height"))?;
			return Ok(rect(x, y, width, height, num("rx")?, num("ry")?));
		}
		"circle" => {
			let radius = num("r")?.unwrap_or(0.0);
			return Ok(ellipse(
				num("cx")?.unwrap_or(0.0),
				num("cy")?.unwrap_or(0.0),
				radius,
				radius,
			));
		}
		"ellipse" => {
			let (rx, ry) = (num("rx")?, num("ry")?);
			// A missing radius takes the value of the other one.
			let radii = (rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
			return Ok(ellipse(
				num("cx")?.unwrap_or(0.0),
				num("cy")?.unwrap_or(0.0),
				radii.0,
				radii.1,
			));
		}
		"line" => {
			let start = [num("x1")?.unwrap_or(0.0), num("y1")?.unwrap_or(0.0)];
			let end = [num("x2")?.unwrap_or(0.0), num("y2")?.unwrap_or(0.0)];
			return Ok(format!("M{}L{}", pair(start), pair(end)));
		}
		_ => {
			let points = attribute(elem, "points")?.unwrap_or_default();
			return Ok(poly(&points, name == "polygon"));
		}
	}
}

/// The value of attribute `key`, if set.
fn attribute(elem: &BytesStart, key: &str) -> Result<Option<String>> {
	let Some(attr) = elem
		.try_get_attribute(key)
		.map_err(|err| return anyhow!("attribute {key}: {err}"))?
	else {
		return Ok(None);
	};
	let value = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0)?;
	return Ok(Some(value.into_owned()));
}

/// The number in attribute `key`, if set. Only plain and `px` values are accepted.
fn number(elem: &BytesStart, key: &str) -> Result<Option<f64>> {
	let Some(value) = attribute(elem, key)? else {
		return Ok(None);
	};
	match split_num_unit(&value) {
		Some((value, "" | "px")) => return Ok(Some(value)),
		_ => bail!("`{key}=\"{value}\"` is not a number"),
	}
}

/// A number for a path, with no zero before the point.
fn short(value: f64) -> String {
	let text = fmt_num(value);
	if let Some(rest) = text.strip_prefix("0.") {
		return format!(".{rest}");
	}
	if let Some(rest) = text.strip_prefix("-0.") {
		return format!("-.{rest}");
	}
	return text;
}

/// Two numbers for a path, `x y`.
fn pair([x, y]: [f64; 2]) -> String {
	return format!("{} {}", short(x), short(y));
}

/// A rectangle, with round corners when `rx` or `ry` is set.
fn rect(x: f64, y: f64, width: f64, height: f64, rx: Option<f64>, ry: Option<f64>) -> String {
	if width <= 0.0 || height <= 0.0 {
		return String::new();
	}
	// A missing radius takes the value of the other one, and no radius is more than half a side.
	let rx = rx.or(ry).unwrap_or(0.0).clamp(0.0, width / 2.0);
	let ry = ry.or(Some(rx)).unwrap_or(0.0).clamp(0.0, height / 2.0);
	if rx == 0.0 || ry == 0.0 {
		return format!(
			"M{}h{}v{}h{}z",
			pair([x, y]),
			short(width),
			short(height),
			short(-width)
		);
	}

	let side_x = width - 2.0 * rx;
	let side_y = height - 2.0 * ry;
	let corner = |dx: f64, dy: f64| {
		return format!("a{} 0 0 1 {}", pair([rx, ry]), pair([dx, dy]));
	};
	// A side of length 0 is left out.
	let line = |command: char, length: f64| {
		if length == 0.0 {
			return String::new();
		}
		return format!("{command}{}", short(length));
	};
	return [
		format!("M{}", pair([x + rx, y])),
		line('h', side_x),
		corner(rx, ry),
		line('v', side_y),
		corner(-rx, ry),
		line('h', -side_x),
		corner(-rx, -ry),
		line('v', -side_y),
		corner(rx, -ry),
		"z".to_owned(),
	]
	.concat();
}

/// An ellipse, as two arcs.
fn ellipse(cx: f64, cy: f64, rx: f64, ry: f64) -> String {
	if rx <= 0.0 || ry <= 0.0 {
		return String::new();
	}
	let radii = pair([rx, ry]);
	return format!(
		"M{}a{radii} 0 1 0 {}a{radii} 0 1 0 {}z",
		pair([cx - rx, cy]),
		pair([2.0 * rx, 0.0]),
		pair([-2.0 * rx, 0.0]),
	);
}

/// A `<polyline>`, or a `<polygon>` when `close` is set.
fn poly(points: &str, close: bool) -> String {
	let points: Vec<String> = PointsParser::from(points)
		.map(|(x, y)| return pair([x, y]))
		.collect();
	let [first, rest @ ..] = points.as_slice() else {
		return String::new();
	};
	if rest.is_empty() {
		return String::new();
	}
	let close = if close { "z" } else { "" };
	return format!("M{first}L{}{close}", rest.join(" "));
}

/// The Slint file for `icons`, with a global named after `out`.
///
/// Each icon is a property named after its file. The view box is one pair of properties, so every
/// icon must have the same one.
///
/// The `paths` layout is the one of `lucide-slint`: an `Icon` holds a list of `PathElem`, and each
/// one says whether it is filled.
pub fn write_global(out: &Path, icons: &[(PathBuf, Icon)], layout: &Layout) -> Result<String> {
	let global = match layout.global {
		Some(name) if is_name(name) => name.to_owned(),
		Some(name) => bail!("{name}: name is not a Slint name"),
		None => global_name(out)?,
	};
	let Some((_, first)) = icons.first() else {
		bail!("no icons to write");
	};
	let [min_x, min_y, width, height] = first.view_box;
	if min_x != 0.0 || min_y != 0.0 {
		bail!("viewBox must start at 0 0");
	}

	// Slint reads `-` and `_` as the same character in a name.
	let mut names: BTreeMap<String, (&Path, &Icon)> = BTreeMap::new();
	for (file, icon) in icons {
		// The numbers are read, not computed, so they must match exactly.
		if icon.view_box.map(f64::to_bits) != first.view_box.map(f64::to_bits) {
			bail!("{}: viewBox differs from other icons", file.display());
		}
		let name = property_name(file)?;
		let name = if layout.paths {
			pascal(&name)
		} else {
			name.replace('_', "-")
		};
		if RESERVED.contains(&name.as_str()) {
			bail!("{}: name is used by svgy", file.display());
		}
		if let Some((other, _)) = names.insert(name, (file, icon)) {
			bail!(
				"{}: name already used by {}",
				file.display(),
				other.display()
			);
		}
	}

	let mut text = format!(
		"// Generated by svgy {}. Do not edit.\n\n",
		env!("CARGO_PKG_VERSION")
	);
	if layout.paths {
		text += "export struct PathElem {\n\tcommand: string,\n\thas_fill: bool,\n}\n\n";
		text += "export struct Icon {\n\tpaths: [PathElem],\n}\n\n";
	}
	writeln!(text, "export global {global} {{")?;
	writeln!(
		text,
		"\tout property <float> viewbox-width: {};",
		fmt_num(width)
	)?;
	writeln!(
		text,
		"\tout property <float> viewbox-height: {};",
		fmt_num(height)
	)?;
	for (name, (_, icon)) in &names {
		if layout.paths {
			write_paths(&mut text, name, icon)?;
		} else {
			writeln!(
				text,
				"\tout property <string> {name}: \"{}\";",
				icon.outline
			)?;
		}
	}
	text += "}\n";
	return Ok(text);
}

/// One icon as an `Icon` property: the outline first, then the filled shapes.
fn write_paths(text: &mut String, name: &str, icon: &Icon) -> Result<()> {
	let items: Vec<String> = [(&icon.outline, false), (&icon.filled, true)]
		.into_iter()
		.filter(|(command, _)| return !command.is_empty())
		.map(|(command, has_fill)| {
			return format!("\t\t\t{{ command: \"{command}\", has_fill: {has_fill} }}");
		})
		.collect();
	writeln!(text, "\tout property <Icon> {name}: {{")?;
	writeln!(text, "\t\tpaths: [\n{}\n\t\t],", items.join(",\n"))?;
	writeln!(text, "\t}};")?;
	return Ok(());
}

/// Whether `text` is a valid Slint name.
fn is_name(text: &str) -> bool {
	return text.starts_with(|ch: char| return ch.is_ascii_alphabetic())
		&& text
			.chars()
			.all(|ch| return ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'));
}

/// `text` in `PascalCase`: `circle-check` gives `CircleCheck`.
fn pascal(text: &str) -> String {
	let mut name = String::new();
	for word in text.split(|ch: char| return !ch.is_ascii_alphanumeric()) {
		let mut chars = word.chars();
		if let Some(first) = chars.next() {
			name.push(first.to_ascii_uppercase());
			name.extend(chars);
		}
	}
	return name;
}

/// The property name for an icon file: its name with no extension.
fn property_name(file: &Path) -> Result<String> {
	let stem = file
		.file_stem()
		.and_then(|stem| return stem.to_str())
		.ok_or_else(|| return anyhow!("{}: no file name", file.display()))?;
	if !is_name(stem) {
		bail!("{}: name is not a Slint name", file.display());
	}
	return Ok(stem.to_owned());
}

/// The global name: the output file name in `PascalCase`.
fn global_name(out: &Path) -> Result<String> {
	let stem = out
		.file_stem()
		.and_then(|stem| return stem.to_str())
		.unwrap_or_default();
	let name = pascal(stem);
	if !is_name(&name) {
		bail!("{}: name is not a Slint name", out.display());
	}
	return Ok(name);
}

#[cfg(test)]
mod tests {
	use super::*;

	fn icon(body: &str) -> Result<Icon> {
		let svg = format!(
			r#"<svg xmlns="http://www.w3.org/2000/svg" fill="none" stroke="currentColor" viewBox="0 0 24 24">{body}</svg>"#
		);
		return to_icon(&svg, false);
	}

	#[test]
	fn shapes_become_one_path() {
		let out =
			icon(r#"<circle cx="12" cy="12" r="10"/><path d="m16 9-5.5 5.5L8 12"/>"#).unwrap();
		assert_eq!(
			out.outline,
			"M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0zM16 9l-5.5 5.5L8 12"
		);
		assert_eq!(out.view_box, [0.0, 0.0, 24.0, 24.0]);
	}

	#[test]
	fn a_round_rect_has_four_corners() {
		let out = icon(r#"<rect width="16" height="16" x="4" y="4" rx="2"/>"#).unwrap();
		assert_eq!(
			out.outline,
			"M6 4h12a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-12a2 2 0 0 1-2-2v-12a2 2 0 0 1 2-2z"
		);
	}

	#[test]
	fn a_full_round_rect_has_no_sides() {
		let out = icon(r#"<rect width="4" height="4" rx="2"/>"#).unwrap();
		assert_eq!(
			out.outline,
			"M2 0a2 2 0 0 1 2 2a2 2 0 0 1-2 2a2 2 0 0 1-2-2a2 2 0 0 1 2-2z"
		);
	}

	#[test]
	fn lines_and_polygons_become_paths() {
		let out =
			icon(r#"<line x1="1" y1="2" x2="3" y2="4"/><polygon points="1,1 5,1 5,5"/>"#).unwrap();
		assert_eq!(out.outline, "M1 2L3 4M1 1L5 1 5 5z");
	}

	/// The app sets the style, so a shape with its own style is refused.
	#[test]
	fn a_shape_with_a_fill_is_refused() {
		let err = icon(r#"<circle cx="12" cy="12" r="2" fill="currentColor"/>"#).unwrap_err();
		assert!(err.to_string().contains("`fill`"), "{err}");
	}

	fn dot(root: &str, radius: &str) -> Result<Icon> {
		let svg = format!(
			r#"<svg xmlns="http://www.w3.org/2000/svg" fill="none" {root} viewBox="0 0 24 24"><circle cx="7.5" cy="7.5" r="{radius}" fill="currentColor"/></svg>"#
		);
		return to_icon(&svg, false);
	}

	/// The stroke covers the dot, so its fill changes nothing.
	#[test]
	fn a_dot_under_the_stroke_keeps_no_fill() {
		let out = dot(r#"stroke="currentColor" stroke-width="2""#, ".5").unwrap();
		assert_eq!(out.outline, "M7 7.5a.5 .5 0 1 0 1 0a.5 .5 0 1 0-1 0z");
		assert!(dot(r#"stroke="currentColor" stroke-width="2""#, "1").is_ok());
	}

	/// The fill shows where the stroke does not reach.
	#[test]
	fn a_visible_fill_is_refused() {
		let wide = dot(r#"stroke="currentColor" stroke-width="2""#, "1.5").unwrap_err();
		assert!(wide.to_string().contains("`fill`"), "{wide}");
		assert!(dot(r#"stroke-width="2""#, ".5").is_err());
		assert!(
			dot(
				r#"stroke="currentColor" stroke-width="2" stroke-opacity=".5""#,
				".5"
			)
			.is_err()
		);
		assert!(
			dot(
				r#"stroke="currentColor" stroke-width="2" stroke-dasharray="1""#,
				".5"
			)
			.is_err()
		);
		assert!(dot(r#"stroke="url(#a)" stroke-width="2""#, ".5").is_err());
	}

	#[test]
	fn a_group_is_refused() {
		let err = icon(r#"<g transform="scale(2)"><path d="M0 0h9"/></g>"#).unwrap_err();
		assert!(err.to_string().contains("<g>"), "{err}");
	}

	#[test]
	fn an_empty_icon_is_refused() {
		assert!(icon("").is_err());
	}

	fn sample(file: &str, commands: &str, size: f64) -> (PathBuf, Icon) {
		return (
			PathBuf::from(file),
			Icon {
				view_box: [0.0, 0.0, size, size],
				outline: commands.to_owned(),
				filled: String::new(),
			},
		);
	}

	#[test]
	fn the_global_is_sorted_by_name() {
		let icons = [
			sample("in/tick.svg", "M7 12l3 3", 24.0),
			sample("in/cpu.svg", "M9 8h6", 24.0),
		];
		let text = write_global(
			Path::new("out/lucide-icons.slint"),
			&icons,
			&Layout::default(),
		)
		.unwrap();
		assert!(text.contains("export global LucideIcons {\n"), "{text}");
		assert!(
			text.contains("\tout property <float> viewbox-width: 24;\n"),
			"{text}"
		);
		let cpu = text.find("cpu:").unwrap();
		let tick = text.find("tick:").unwrap();
		assert!(cpu < tick, "{text}");
		assert!(
			text.contains("\tout property <string> tick: \"M7 12l3 3\";\n"),
			"{text}"
		);
	}

	#[test]
	fn another_view_box_is_refused() {
		let icons = [sample("a.svg", "M0 0", 24.0), sample("b.svg", "M0 0", 16.0)];
		assert!(write_global(Path::new("icons.slint"), &icons, &Layout::default()).is_err());
	}

	/// `a-b` and `a_b` are the same name in Slint.
	#[test]
	fn the_same_name_twice_is_refused() {
		let icons = [
			sample("x/a-b.svg", "M0 0", 24.0),
			sample("y/a_b.svg", "M0 0", 24.0),
		];
		let err = write_global(Path::new("icons.slint"), &icons, &Layout::default()).unwrap_err();
		assert!(err.to_string().contains("already used"), "{err}");

		let icons = [sample("viewbox_width.svg", "M0 0", 24.0)];
		assert!(write_global(Path::new("icons.slint"), &icons, &Layout::default()).is_err());
	}

	#[test]
	fn a_name_must_start_with_a_letter() {
		let icons = [sample("1st.svg", "M0 0", 24.0)];
		assert!(write_global(Path::new("icons.slint"), &icons, &Layout::default()).is_err());
	}

	/// With the fills kept, a dot goes to the filled path even when the stroke hides it.
	#[test]
	fn kept_fills_go_to_their_own_path() {
		let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" fill="none" stroke="currentColor" stroke-width="2" viewBox="0 0 24 24"><path d="M3 3v16"/><circle cx="7.5" cy="7.5" r=".5" fill="currentColor"/><rect width="4" height="4" fill="red"/></svg>"#;
		let out = to_icon(svg, true).unwrap();
		assert_eq!(out.outline, "M3 3v16");
		assert_eq!(
			out.filled,
			"M7 7.5a.5 .5 0 1 0 1 0a.5 .5 0 1 0-1 0zM0 0h4v4h-4z"
		);
	}

	/// SVG fills a shape black when nothing sets its fill.
	#[test]
	fn no_fill_on_the_root_means_filled() {
		let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M0 0h9v9z"/><path fill="none" d="M1 1h2"/></svg>"#;
		let out = to_icon(svg, true).unwrap();
		assert_eq!(out.filled, "M0 0h9v9z");
		assert_eq!(out.outline, "M1 1h2");
	}

	#[test]
	fn the_paths_layout_matches_lucide_slint() {
		let mut tick = sample("in/circle-check.svg", "M7 12l3 3", 24.0);
		tick.1.filled = "M1 1h1".to_owned();
		let icons = [tick, sample("in/cpu.svg", "M9 8h6", 24.0)];
		let layout = Layout {
			paths: true,
			global: Some("IconSet"),
		};
		let text = write_global(Path::new("out/lucide.slint"), &icons, &layout).unwrap();
		assert!(
			text.contains("export struct PathElem {\n\tcommand: string,\n\thas_fill: bool,\n}\n"),
			"{text}"
		);
		assert!(
			text.contains("export struct Icon {\n\tpaths: [PathElem],\n}\n"),
			"{text}"
		);
		assert!(text.contains("export global IconSet {\n"), "{text}");
		assert!(
			text.contains(
				"\tout property <Icon> CircleCheck: {\n\t\tpaths: [\n\
				 \t\t\t{ command: \"M7 12l3 3\", has_fill: false },\n\
				 \t\t\t{ command: \"M1 1h1\", has_fill: true }\n\t\t],\n\t};\n"
			),
			"{text}"
		);
		assert!(
			text.contains("\t\t\t{ command: \"M9 8h6\", has_fill: false }\n\t\t],"),
			"{text}"
		);
	}

	#[test]
	fn a_bad_global_name_is_refused() {
		let icons = [sample("a.svg", "M0 0", 24.0)];
		let layout = Layout {
			paths: false,
			global: Some("1Icons"),
		};
		assert!(write_global(Path::new("icons.slint"), &icons, &layout).is_err());
	}
}
