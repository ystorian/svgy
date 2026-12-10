// src/cli.rs

//! Command-line interface (clap).

use clap::{Args, Parser};
use std::path::PathBuf;

/// Default size (1024 x 1024).
pub const DEFAULT_SIZE: u32 = 1024;

/// Default suffix when the output is not specified.
pub const DEFAULT_SUFFIX: &str = "svgy";

/// Suffix used for `--round`.
pub const ROUND_SUFFIX: &str = "round";

/// Default padding applied to `--round` when the SVG has full-canvas background.
pub const DEFAULT_ROUND_PADDING: f64 = 0.1;

/// Difference budget for the precision search, `0.02`= 2%.
pub const DEFAULT_PRECISION_THRESHOLD: f64 = 0.02;

/// Difference budget for `--slint`, `0.005` = 0.5%.
///
/// The budget is an average over the whole render, so a small local error stays under 2%. Icons for
/// `--slint` keep their size, often 24 pixels, and rounding then moves an edge by up to 4% of the
/// icon. On the Lucide icons, 2% let line ends poke out, and 0.5% showed no visible change.
pub const SLINT_PRECISION_THRESHOLD: f64 = 0.005;

#[derive(Parser)]
#[command(
	name = "svgy",
	version,
	about = "Convert an SVG to PNG / ICO / ICNS, or resize an SVG"
)]
// `Option<Option<PathBuf>>` is how clap spells a flag with an optional value, and all three cases
// are meaningful here: absent, present bare (derive the name), present with a path.
#[expect(clippy::option_option, reason = "clap optional-value flag")]
// The flags are independent switches on one command line.
#[expect(clippy::struct_excessive_bools, reason = "independent CLI switches")]
/// Command-line arguments.
pub struct Cli {
	/// Input SVG files. Only `--slint` takes more than one.
	#[arg(required = true)]
	pub inputs: Vec<PathBuf>,

	/// Write an SVG (default when no other target is given).
	#[arg(long, value_name = "PATH", num_args = 0..=1, require_equals = true)]
	pub svg: Option<Option<PathBuf>>,

	/// Write a PNG.
	#[arg(long, value_name = "PATH", num_args = 0..=1, require_equals = true)]
	pub png: Option<Option<PathBuf>>,

	/// Write a Windows icon.
	#[arg(long, value_name = "PATH", num_args = 0..=1, require_equals = true)]
	pub ico: Option<Option<PathBuf>>,

	/// Write a macOS icon.
	#[arg(long, value_name = "PATH", num_args = 0..=1, require_equals = true)]
	pub icns: Option<Option<PathBuf>>,

	/// Write an SVG resized to fit in a circle.
	#[arg(long, value_name = "PATH", num_args = 0..=1, require_equals = true)]
	pub round: Option<Option<PathBuf>>,

	/// Write the path commands of each input to a Slint global.
	#[arg(long, value_name = "PATH", num_args = 0..=1, require_equals = true)]
	pub slint: Option<Option<PathBuf>>,

	/// Write each icon as a list of paths with a fill flag, as lucide-slint does.
	#[arg(long = "slint-paths", requires = "slint")]
	pub slint_paths: bool,

	/// Name of the Slint global; the default comes from the filename.
	#[arg(long = "slint-global", value_name = "NAME", requires = "slint")]
	pub slint_global: Option<String>,

	/// Target size of the output.
	#[command(flatten)]
	pub size: SizeOpts,

	/// Fraction of the inscribed circle's radius left empty (0.0..1.0); --round only.
	#[arg(
		long,
		value_name = "FRACTION",
		num_args = 0..=1,
		require_equals = true,
		default_missing_value = "0.1"
	)]
	pub padding: Option<f64>,

	/// Budget for the precision search, as a fraction (0.0..1.0) of the source render.
	#[arg(
		long,
		value_name = "FRACTION",
		num_args = 0..=1,
		require_equals = true,
		default_missing_value = "0.02"
	)]
	pub precision: Option<f64>,

	/// Keep the fixed precision of the optimizer instead of searching for the lowest one.
	#[arg(long = "no-precision")]
	pub no_precision: bool,

	/// Suffix used when a destination is not specified.
	#[arg(long, default_value = DEFAULT_SUFFIX)]
	pub suffix: String,

	/// Keep the original dimensions.
	#[arg(long = "no-resize")]
	pub no_resize: bool,

	/// Fit the canvas to the artwork instead of padding it to the requested size.
	#[arg(long = "no-square")]
	pub no_square: bool,

	/// Skip oxipng optimization.
	#[arg(long = "no-optimize")]
	pub no_optimize: bool,

	/// Compress PNG with Zopfli: 1~5% smaller, 100x times slower.
	#[arg(long)]
	pub zopfli: bool,

	/// Skip the 256-color BMP entries for 16x16 and 32x32.
	#[arg(long = "no-legacy-ico")]
	pub no_legacy: bool,

	/// Remove every <image> element instead of stopping.
	#[arg(long = "strip-images")]
	pub strip_images: bool,
}

impl Cli {
	/// `true` when no output target was requested, in which case `--svg` is implied. Any explicit
	/// target turns that default off.
	pub fn no_target(&self) -> bool {
		return self.svg.is_none()
			&& self.png.is_none()
			&& self.ico.is_none()
			&& self.icns.is_none()
			&& self.round.is_none()
			&& self.slint.is_none();
	}

	/// Whether an SVG output is wanted, and where it goes.
	pub fn svg_target(&self) -> Option<&Option<PathBuf>> {
		if self.no_target() {
			// The implicit default: `svgy file.svg` -> `file.svgy.svg`.
			return Some(&None);
		}
		return self.svg.as_ref();
	}
}

/// Target size, preserving aspect ratio and fitting inside the box.
#[derive(Clone, Copy)]
pub enum Target {
	/// Longest side becomes `N`.
	Square(u32),
	/// Fixed width, height derived from aspect ratio.
	Width(u32),
	/// Fixed height, width derived from aspect ratio.
	Height(u32),
	/// Fit inside Width x Height.
	Both(u32, u32),
}

impl Target {
	/// The canvas the target asks for, per axis. `None` means the axis is free: only one dimension
	/// was given, so the other follows the aspect ratio and cannot be padded to a known size.
	pub fn canvas(self) -> (Option<f64>, Option<f64>) {
		match self {
			Target::Square(n) => return (Some(f64::from(n)), Some(f64::from(n))),
			Target::Width(w) => return (Some(f64::from(w)), None),
			Target::Height(height) => return (None, Some(f64::from(height))),
			Target::Both(w, height) => return (Some(f64::from(w)), Some(f64::from(height))),
		}
	}
}

/// Target size options.
#[derive(Args, Clone, Copy)]
pub struct SizeOpts {
	/// Longest side in pixels; takes precedence over --width/--height.
	#[arg(short = 's', long = "size")]
	pub size: Option<u32>,
	/// Target width in pixels.
	#[arg(long)]
	pub width: Option<u32>,
	/// Target height in pixels.
	#[arg(long)]
	pub height: Option<u32>,
}

impl SizeOpts {
	/// Resolve to a [`Target`], or `None` if no size was given.
	pub fn target(&self) -> Option<Target> {
		match (self.size, self.width, self.height) {
			(Some(size), _, _) => return Some(Target::Square(size)),
			(None, Some(w), Some(height)) => return Some(Target::Both(w, height)),
			(None, Some(w), None) => return Some(Target::Width(w)),
			(None, None, Some(height)) => return Some(Target::Height(height)),
			(None, None, None) => return None,
		}
	}

	/// The target to resize by, falling back to [`DEFAULT_SIZE`].
	pub fn target_or_default(&self) -> Target {
		return self.target().unwrap_or(Target::Square(DEFAULT_SIZE));
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::path::Path;

	fn parse(args: &[&str]) -> Cli {
		return Cli::try_parse_from(args).expect("parse");
	}

	#[test]
	fn bare_input_implies_svg() {
		let cli = parse(&["svgy", "logo.svg"]);
		assert!(cli.no_target());
		assert!(matches!(cli.svg_target(), Some(None)));
	}

	#[test]
	fn explicit_target_drops_the_implicit_svg() {
		let cli = parse(&["svgy", "logo.svg", "--png"]);
		assert!(!cli.no_target());
		assert!(cli.svg_target().is_none());
		assert!(matches!(cli.png, Some(None)));
	}

	#[test]
	fn svg_can_be_kept_alongside_another_target() {
		let cli = parse(&["svgy", "logo.svg", "--png", "--svg"]);
		assert!(matches!(cli.svg_target(), Some(None)));
		assert!(matches!(cli.png, Some(None)));
	}

	#[test]
	fn targets_take_an_optional_path() {
		let cli = parse(&["svgy", "logo.svg", "--icns=macos/logo.icns", "--ico"]);
		assert_eq!(
			cli.icns.as_ref().unwrap().as_deref(),
			Some(Path::new("macos/logo.icns"))
		);
		assert!(matches!(cli.ico, Some(None)));
	}

	#[test]
	fn slint_takes_many_inputs() {
		let cli = parse(&["svgy", "a.svg", "b.svg", "--slint=icons.slint"]);
		assert_eq!(cli.inputs.len(), 2);
		assert!(!cli.no_target());
		assert_eq!(
			cli.slint.as_ref().unwrap().as_deref(),
			Some(Path::new("icons.slint"))
		);
	}

	#[test]
	fn slint_options_need_slint() {
		assert!(Cli::try_parse_from(["svgy", "a.svg", "--slint-paths"]).is_err());
		assert!(Cli::try_parse_from(["svgy", "a.svg", "--slint-global=Icons"]).is_err());
		let cli = parse(&[
			"svgy",
			"a.svg",
			"--slint=x.slint",
			"--slint-paths",
			"--slint-global=IconSet",
		]);
		assert!(cli.slint_paths);
		assert_eq!(cli.slint_global.as_deref(), Some("IconSet"));
	}

	#[test]
	fn an_input_is_required() {
		assert!(Cli::try_parse_from(["svgy", "--svg"]).is_err());
	}

	#[test]
	fn bare_padding_is_the_default_fraction() {
		let cli = parse(&["svgy", "logo.svg", "--round", "--padding"]);
		assert_eq!(cli.padding, Some(DEFAULT_ROUND_PADDING));
		let cli = parse(&["svgy", "logo.svg", "--round", "--padding=0.25"]);
		assert_eq!(cli.padding, Some(0.25));
		let cli = parse(&["svgy", "logo.svg", "--round"]);
		assert_eq!(cli.padding, None);
	}

	#[test]
	fn bare_precision_is_the_default_threshold() {
		let cli = parse(&["svgy", "logo.svg", "--precision"]);
		assert_eq!(cli.precision, Some(DEFAULT_PRECISION_THRESHOLD));
		let cli = parse(&["svgy", "logo.svg", "--precision=0.005"]);
		assert_eq!(cli.precision, Some(0.005));
		let cli = parse(&["svgy", "logo.svg"]);
		assert_eq!(cli.precision, None);
	}

	/// The search runs unless it is turned off, and then the budget is irrelevant.
	#[test]
	#[expect(clippy::float_cmp_const, reason = "the value is copied, not computed")]
	fn the_search_runs_unless_no_precision_is_given() {
		use crate::svg_optimize::{Opts, Precision};

		let cli = parse(&["svgy", "logo.svg"]);
		assert!(matches!(
			Opts::from_cli(&cli).precision,
			Precision::Adaptive { threshold } if threshold == DEFAULT_PRECISION_THRESHOLD
		));

		let cli = parse(&["svgy", "logo.svg", "--no-precision"]);
		assert!(matches!(Opts::from_cli(&cli).precision, Precision::Default));

		let cli = parse(&["svgy", "logo.svg", "--no-precision", "--precision=0.5"]);
		assert!(matches!(Opts::from_cli(&cli).precision, Precision::Default));
	}

	/// `--slint` has a smaller budget, and `--precision` still sets it.
	#[test]
	#[expect(
		clippy::float_cmp_const,
		clippy::float_cmp,
		reason = "the value is copied, not computed"
	)]
	fn slint_has_its_own_budget() {
		use crate::svg_optimize::{Opts, Precision};

		let cli = parse(&["svgy", "a.svg", "--slint=x.slint"]);
		assert!(matches!(
			Opts::from_cli(&cli).precision,
			Precision::Adaptive { threshold } if threshold == SLINT_PRECISION_THRESHOLD
		));
		let cli = parse(&["svgy", "a.svg", "--slint=x.slint", "--precision=0.01"]);
		assert!(matches!(
			Opts::from_cli(&cli).precision,
			Precision::Adaptive { threshold } if threshold == 0.01
		));
	}

	/// Zopfli is opt-in.
	#[test]
	fn zopfli_is_off_by_default() {
		let cli = parse(&["svgy", "logo.svg", "--png"]);
		assert!(!cli.zopfli);
		let cli = parse(&["svgy", "logo.svg", "--png", "--zopfli"]);
		assert!(cli.zopfli);
	}

	#[test]
	fn size_defaults_to_the_documented_value() {
		let cli = parse(&["svgy", "logo.svg"]);
		assert!(matches!(
			cli.size.target_or_default(),
			Target::Square(DEFAULT_SIZE)
		));
		let cli = parse(&["svgy", "logo.svg", "--width=200"]);
		assert!(matches!(cli.size.target_or_default(), Target::Width(200)));
	}
}
