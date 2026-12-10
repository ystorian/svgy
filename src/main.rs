// src/main.rs

#![deny(unsafe_code)]

mod affine;
mod cli;
mod icns;
mod ico;
mod numeric;
mod optimize;
mod render;
mod round;
mod slint;
mod svg_circle;
mod svg_clip;
mod svg_display;
mod svg_fill;
mod svg_gradient;
mod svg_id;
mod svg_image;
mod svg_mix;
mod svg_namespace;
mod svg_optimize;
mod svg_pair;
mod svg_path;
mod svg_resize;
mod svg_smooth;
mod svg_stroke;
mod svg_style;
mod svg_text;

use anyhow::{Context as _, Result, bail};
use clap::Parser as _;
use cli::{Cli, ROUND_SUFFIX};
use resvg::usvg;
use std::path::{Path, PathBuf};
use std::{fs, process};

fn main() {
	if let Err(err) = run() {
		eprintln!("Error: {err:#}");
		process::exit(1);
	}
}

/// Run the command line and write each target.
fn run() -> Result<()> {
	let cli = Cli::parse();

	// `--precision=2` meaning "2 percent" would otherwise silently pick the coarsest output.
	if let Some(fraction) = cli.precision
		&& !(0.0..=1.0).contains(&fraction)
	{
		bail!("--precision must be a fraction between 0.0 and 1.0, got {fraction}");
	}

	if let Some(dest) = &cli.slint {
		return write_slint(&cli, dest.as_deref());
	}
	let [input] = cli.inputs.as_slice() else {
		bail!("Give one input, or use --slint.");
	};
	let src = read_input(&cli, input)?;

	// Resize first: every other target is derived from the resized document, so
	// `--size` reaches the SVG, the PNG and the rounded output alike.
	let resized = if cli.no_resize {
		src
	} else {
		let canvas = if cli.no_square {
			svg_resize::Canvas::Tight
		} else {
			svg_resize::Canvas::Padded
		};
		svg_resize::transform_svg(&src, cli.size.target_or_default(), canvas)?
	};

	// One set of settings for both SVG targets: `--no-optimize` covers oxvg as well as oxipng.
	let svg_opt = svg_optimize::Opts::from_cli(&cli);

	if let Some(dest) = cli.svg_target() {
		let out = resolve_output(input, dest.as_deref(), &cli.suffix, "svg")?;
		let svg = svg_optimize::maybe_optimize(&resized, svg_opt)?;
		warn_fallback(input, &svg);
		write(&out, svg.svg.as_bytes())?;
		report_precision(&svg);
	}

	// One parse shared by every raster target.
	if cli.png.is_some() || cli.ico.is_some() || cli.icns.is_some() {
		let tree = render::load_tree_from_data(resized.as_bytes())?;
		let opt = optimize::Opts::from_cli(&cli);

		if let Some(dest) = &cli.png {
			let out = resolve_output(input, dest.as_deref(), &cli.suffix, "png")?;
			write_png(&tree, &out, opt)?;
		}
		if let Some(dest) = &cli.ico {
			let out = resolve_output(input, dest.as_deref(), &cli.suffix, "ico")?;
			let entries = ico::write_ico(&tree, opt, !cli.no_legacy, &out)?;
			println!(
				"Wrote {} ({} sizes, {entries} entries)",
				out.display(),
				ico::SIZES.len()
			);
		}
		if let Some(dest) = &cli.icns {
			let out = resolve_output(input, dest.as_deref(), &cli.suffix, "icns")?;
			icns::write_icns(&tree, opt, &out)?;
			println!("Wrote {}", out.display());
		}
	}

	// Rounding runs last, inside whatever canvas the resize established.
	if let Some(dest) = &cli.round {
		let out = resolve_output(input, dest.as_deref(), ROUND_SUFFIX, "svg")?;
		let rounded = round::round_str(&resized, cli.padding)?;
		let svg = svg_optimize::maybe_optimize(&rounded.svg, svg_opt)?;
		warn_fallback(input, &svg);
		write(&out, svg.svg.as_bytes())?;
		let chosen = if rounded.auto_padding { ", chosen" } else { "" };
		println!(
			"  scaled content x{:.4} into r={} circle (padding {}{chosen})",
			rounded.scale,
			numeric::fmt_num(rounded.radius),
			numeric::fmt_num(rounded.padding),
		);
		report_precision(&svg);
	}

	return Ok(());
}

/// Write the icons of all inputs to one Slint file.
///
/// The app draws each icon at its own size, so the inputs are not resized: a resize would also move
/// the artwork to the center, and icons of one set line up on the same grid.
fn write_slint(cli: &Cli, dest: Option<&Path>) -> Result<()> {
	if cli.svg.is_some()
		|| cli.png.is_some()
		|| cli.ico.is_some()
		|| cli.icns.is_some()
		|| cli.round.is_some()
	{
		bail!("Use --slint without other targets.");
	}
	if cli.size.target().is_some() || cli.no_resize || cli.no_square {
		bail!("--slint keeps the size of each icon.");
	}
	// The default name comes from the input, so many inputs need a path.
	let out = match (dest, cli.inputs.as_slice()) {
		(Some(_), [first, ..]) | (None, [first]) => {
			resolve_output(first, dest, &cli.suffix, "slint")?
		}
		_ => bail!("Give a path: --slint=<path>."),
	};

	let opts = svg_optimize::Opts::from_cli(cli);
	let mut icons = Vec::with_capacity(cli.inputs.len());
	for input in &cli.inputs {
		let src = read_input(cli, input)?;
		let svg = svg_optimize::maybe_optimize(&src, opts)?;
		warn_fallback(input, &svg);
		let icon = slint::to_icon(&svg.svg, cli.slint_paths)
			.with_context(|| return input.display().to_string())?;
		icons.push((input.clone(), icon));
	}

	let layout = slint::Layout {
		paths: cli.slint_paths,
		global: cli.slint_global.as_deref(),
	};
	let text = slint::write_global(&out, &icons, &layout)?;
	fs::write(&out, &text).with_context(|| format!("writing {}", out.display()))?;
	println!(
		"Wrote {} ({} icons, {} bytes)",
		out.display(),
		icons.len(),
		text.len()
	);
	return Ok(());
}

/// Read `input` and remove what svgy cannot draw.
fn read_input(cli: &Cli, input: &Path) -> Result<String> {
	let src = fs::read_to_string(input).with_context(|| format!("reading {}", input.display()))?;

	// A bitmap cannot be rendered and cannot be converted to paths, so the document is rejected
	// before any work is done on it, unless the caller asks for the image to be dropped.
	let (stripped, had_images) = svg_image::strip_images(&src)?;
	let src = if had_images {
		if !cli.strip_images {
			bail!(
				"<image> is not supported: svgy converts vector artwork, and an image would be \
				 missing from the PNG, ICO and ICNS output. Trace it to paths first, or pass \
				 --strip-images to remove it."
			);
		}
		eprintln!(
			"Warning: {}: <image> is not supported and was removed.",
			input.display()
		);
		stripped
	} else {
		src
	};

	// Text cannot be rendered, so it is removed before anything else looks at the document: every
	// target then agrees on what the artwork is.
	let (src, had_text) = svg_text::strip_text(&src)?;
	if had_text {
		eprintln!(
			"Warning: {}: <text> is not supported and was removed. Convert it to paths \
			 first (Inkscape: Path > Object to Path).",
			input.display()
		);
	}

	// A clip the size of the canvas goes before the resize pads the canvas.
	let src = svg_clip::strip_canvas_clips(&src, svg_optimize::is_dynamic(&src)?)?;

	return Ok(src);
}

/// Pixel size of the tree, at least 1.
fn cmd_png_size(tree: &usvg::Tree) -> (u32, u32) {
	// Rounding to whole pixels is the point of the cast, and `max(1.0)` keeps the value positive
	// before it is taken.
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "round to whole pixels"
	)]
	let round = |value: f32| return f64::from(value).round().max(1.0) as u32;
	let size = tree.size();
	return (round(size.width()), round(size.height()));
}

/// Render the tree and write it as a PNG.
fn write_png(tree: &usvg::Tree, out: &Path, opt: optimize::Opts) -> Result<()> {
	// The tree already carries the requested size, so the PNG is its intrinsic size: no letterbox,
	// and `--size` means the same thing it does for the SVG.
	let (w, height) = cmd_png_size(tree);
	let pixmap = render::render_size(tree, w, height)?;
	let png = render::encode_png(&pixmap)?;
	let png = optimize::maybe_optimize(png, opt)?;
	fs::write(out, &png).with_context(|| format!("writing {}", out.display()))?;
	println!(
		"Wrote {} ({w}x{height}, {} bytes)",
		out.display(),
		png.len()
	);
	return Ok(());
}

/// Show why the precision search fell back, with the filename.
fn warn_fallback(input: &Path, out: &svg_optimize::Optimized) {
	if let Some(warning) = &out.warning {
		eprintln!("Warning: {}: {warning}", input.display());
	}
}

/// Report what the precision search settled on, when it ran.
fn report_precision(out: &svg_optimize::Optimized) {
	if let Some(precision) = out.precision {
		// A mix names the range it spans, since only some elements reach the top of it.
		let level = match out.upgrades {
			Some(n) => format!("precision 0 to {precision} ({n} refined)"),
			None => format!("precision {precision}"),
		};
		match out.difference {
			Some(diff) => println!("  {level}, {:.2}% difference", diff * 100.0),
			None => println!("  {level}"),
		}
	}
}

/// Write bytes to a file and report it.
fn write(out: &Path, bytes: &[u8]) -> Result<()> {
	fs::write(out, bytes).with_context(|| format!("writing {}", out.display()))?;
	println!("Wrote {} ({} bytes)", out.display(), bytes.len());
	return Ok(());
}

/// Where a target writes: the explicit destination if given, else the source name with `suffix` and
/// `ext` beside it, `logo.svg` -> `logo.svgy.png`.
///
/// A destination may name a directory that does not exist yet, as the icons-into-subfolders example
/// does, so the parent is created here rather than failing partway through a multi-target run.
fn resolve_output(input: &Path, dest: Option<&Path>, suffix: &str, ext: &str) -> Result<PathBuf> {
	let out = match dest {
		Some(path) => path.to_path_buf(),
		None => default_name(input, suffix, ext),
	};
	if let Some(dir) = out.parent()
		&& !dir.as_os_str().is_empty()
	{
		fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
	}
	return Ok(out);
}

/// Source name with `suffix` and `ext` added.
fn default_name(input: &Path, suffix: &str, ext: &str) -> PathBuf {
	let stem = input
		.file_stem()
		.and_then(|name| return name.to_str())
		.unwrap_or("out");
	return input.with_file_name(format!("{stem}.{suffix}.{ext}"));
}

#[cfg(test)]
mod tests {
	use super::*;
	use cli::DEFAULT_SUFFIX;

	#[test]
	fn default_names_carry_the_suffix() {
		let input = Path::new("art/logo.svg");
		assert_eq!(
			default_name(input, DEFAULT_SUFFIX, "png"),
			Path::new("art/logo.svgy.png")
		);
		assert_eq!(
			default_name(input, DEFAULT_SUFFIX, "svg"),
			Path::new("art/logo.svgy.svg")
		);
		assert_eq!(
			default_name(input, "v2", "icns"),
			Path::new("art/logo.v2.icns")
		);
	}

	/// `--svg` and `--round` both write an SVG, so `--round` uses its own suffix and the two never
	/// claim the same path.
	#[test]
	fn round_never_collides_with_svg() {
		let input = Path::new("logo.svg");
		let svg = default_name(input, DEFAULT_SUFFIX, "svg");
		let round = default_name(input, ROUND_SUFFIX, "svg");
		assert_eq!(svg, Path::new("logo.svgy.svg"));
		assert_eq!(round, Path::new("logo.round.svg"));
		assert_ne!(svg, round);
	}

	/// A custom `--suffix` moves the SVG but leaves `--round` where it is.
	#[test]
	fn custom_suffix_does_not_move_round() {
		let input = Path::new("logo.svg");
		assert_eq!(default_name(input, "v2", "svg"), Path::new("logo.v2.svg"));
		assert_eq!(
			default_name(input, ROUND_SUFFIX, "svg"),
			Path::new("logo.round.svg")
		);
	}

	/// `--size` pads the canvas to the square for the SVG and the PNG alike: a 200x100 source
	/// becomes 1024x1024, with the artwork centered.
	#[test]
	fn size_pads_to_the_square_for_both_outputs() {
		let src = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100"><rect width="200" height="100" fill="#000"/></svg>"##;
		let resized =
			svg_resize::transform_svg(src, cli::Target::Square(1024), svg_resize::Canvas::Padded)
				.unwrap();
		assert!(resized.contains(r#"viewBox="0 0 1024 1024""#), "{resized}");
		// The 200 x 100 artwork is scaled by 5.12 and pushed down by (1024 - 512) / 2.
		assert!(resized.contains(r#"y="256""#), "{resized}");

		let tree = render::load_tree_from_data(resized.as_bytes()).unwrap();
		assert_eq!(cmd_png_size(&tree), (1024, 1024));
	}

	/// `--no-square` fits the canvas to the artwork: the same source stays 1024x512.
	#[test]
	fn no_square_keeps_the_aspect_ratio() {
		let src = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100"><rect width="200" height="100" fill="#000"/></svg>"##;
		let resized =
			svg_resize::transform_svg(src, cli::Target::Square(1024), svg_resize::Canvas::Tight)
				.unwrap();
		assert!(resized.contains(r#"viewBox="0 0 1024 512""#));

		let tree = render::load_tree_from_data(resized.as_bytes()).unwrap();
		assert_eq!(cmd_png_size(&tree), (1024, 512));
	}

	/// `--width`/`--height` together fit inside the box, and the box is what the output measures.
	#[test]
	fn width_and_height_fill_the_box() {
		let src = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100"><rect width="200" height="100" fill="#000"/></svg>"##;
		let resized =
			svg_resize::transform_svg(src, cli::Target::Both(300, 300), svg_resize::Canvas::Padded)
				.unwrap();
		let tree = render::load_tree_from_data(resized.as_bytes()).unwrap();
		assert_eq!(cmd_png_size(&tree), (300, 300));

		let tight =
			svg_resize::transform_svg(src, cli::Target::Both(300, 300), svg_resize::Canvas::Tight)
				.unwrap();
		let tree = render::load_tree_from_data(tight.as_bytes()).unwrap();
		assert_eq!(cmd_png_size(&tree), (300, 150));
	}
}
