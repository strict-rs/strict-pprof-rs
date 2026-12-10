use std::collections::BTreeMap;
use std::io::Write;

use svg::Document;
use svg::node::element::Rectangle;
use svg::node::element::Text;

use crate::Error;
use crate::Report;
use crate::Result;

const DEFAULT_IMAGE_WIDTH: u32 = 1200;
const DEFAULT_FRAME_HEIGHT: u32 = 16;
const DEFAULT_FONT_SIZE: u32 = 12;
const DEFAULT_FONT_FAMILY: &str = "Verdana";
const DEFAULT_TITLE: &str = "Flamegraph";
const DEFAULT_MIN_FRAME_WIDTH: u32 = 1;
const TITLE_BASELINE: u32 = 20;
const TITLE_HEIGHT: u32 = 28;
const TEXT_PADDING_X: f64 = 3.0;

/// Rendering options for `pprof` SVG flamegraphs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
  /// Explicit SVG image width. `None` uses the default width.
  pub image_width:     Option<u32>,
  /// Height in pixels for each stack frame rectangle.
  pub frame_height:    u32,
  /// Font size in pixels for title and frame labels.
  pub font_size:       u32,
  /// Font family used for SVG text.
  pub font_family:     String,
  /// Flamegraph title.
  pub title:           String,
  /// Minimum frame width in pixels before a frame is rendered.
  pub min_frame_width: u32,
}

impl Default for Options {
  fn default() -> Self {
    Self {
      image_width:     Some(DEFAULT_IMAGE_WIDTH),
      frame_height:    DEFAULT_FRAME_HEIGHT,
      font_size:       DEFAULT_FONT_SIZE,
      font_family:     DEFAULT_FONT_FAMILY.to_owned(),
      title:           DEFAULT_TITLE.to_owned(),
      min_frame_width: DEFAULT_MIN_FRAME_WIDTH,
    }
  }
}

struct ValidatedOptions<'a> {
  image_width:     u32,
  frame_height:    u32,
  font_size:       u32,
  font_family:     &'a str,
  title:           &'a str,
  min_frame_width: u32,
}

#[derive(Default)]
struct FlameNode {
  count:    u64,
  children: BTreeMap<String, FlameNode>,
}

impl FlameNode {
  fn insert_stack(&mut self, stack: &[String], count: u64) {
    self.count = self.count.saturating_add(count);

    let Some((label, remaining_stack)) = stack.split_first() else {
      return;
    };

    self
      .children
      .entry(label.clone())
      .or_default()
      .insert_stack(remaining_stack, count);
  }

  fn max_depth(&self) -> usize {
    self
      .children
      .values()
      .map(|child| child.max_depth().saturating_add(1))
      .max()
      .unwrap_or_default()
  }
}

pub(crate) fn write_report<W>(report: &Report, writer: W, options: &Options) -> Result<()>
where
  W: Write,
{
  let options = validate_options(options)?;
  let root = aggregate_report(report);
  let document = render_document(&root, &options);
  svg::write(writer, &document).map_err(Error::FlamegraphOutput)
}

fn validate_options(options: &Options) -> Result<ValidatedOptions<'_>> {
  let image_width = match options.image_width {
    Some(0) => return Err(Error::InvalidFlamegraphOptions("image_width must be greater than zero".to_owned())),
    Some(width) => width,
    None => DEFAULT_IMAGE_WIDTH,
  };

  if options.frame_height == 0 {
    return Err(Error::InvalidFlamegraphOptions("frame_height must be greater than zero".to_owned()));
  }
  if options.font_size == 0 {
    return Err(Error::InvalidFlamegraphOptions("font_size must be greater than zero".to_owned()));
  }
  if options.min_frame_width == 0 {
    return Err(Error::InvalidFlamegraphOptions(
      "min_frame_width must be greater than zero".to_owned(),
    ));
  }

  Ok(ValidatedOptions {
    image_width,
    frame_height: options.frame_height,
    font_size: options.font_size,
    font_family: &options.font_family,
    title: &options.title,
    min_frame_width: options.min_frame_width,
  })
}

fn aggregate_report(report: &Report) -> FlameNode {
  let mut root = FlameNode::default();

  for (frames, count) in &report.data {
    let Ok(sample_count) = u64::try_from(*count) else {
      continue;
    };
    if sample_count == 0 {
      continue;
    }

    let stack = stack_path(frames);
    root.insert_stack(&stack, sample_count);
  }

  root
}

fn stack_path(frames: &crate::Frames) -> Vec<String> {
  let mut path = vec![frames.thread_name_or_id()];
  for frame in frames.frames.iter().rev() {
    for symbol in frame.iter().rev() {
      path.push(symbol.name());
    }
  }
  path
}

fn render_document(root: &FlameNode, options: &ValidatedOptions<'_>) -> Document {
  let stack_height = u32::try_from(root.max_depth())
    .unwrap_or(u32::MAX)
    .saturating_mul(options.frame_height);
  let image_height = TITLE_HEIGHT.saturating_add(stack_height).saturating_add(4);

  let document = Document::new()
    .set("xmlns", "http://www.w3.org/2000/svg")
    .set("version", "1.1")
    .set("width", options.image_width)
    .set("height", image_height)
    .set("viewBox", (0, 0, options.image_width, image_height))
    .add(
      Text::new(options.title)
        .set("x", 8)
        .set("y", TITLE_BASELINE)
        .set("font-size", options.font_size)
        .set("font-family", options.font_family)
        .set("fill", "#111111"),
    );

  if root.count == 0 {
    return document;
  }

  render_children(document, root, 0, 0.0, f64::from(options.image_width), options)
}

fn render_children(
  mut document: Document,
  parent: &FlameNode,
  depth: usize,
  x: f64,
  width: f64,
  options: &ValidatedOptions<'_>,
) -> Document {
  let mut child_x = x;
  let parent_count = parent.count;
  for (label, child) in &parent.children {
    let child_width = width * child.count as f64 / parent_count as f64;
    if child_width < f64::from(options.min_frame_width) {
      child_x += child_width;
      continue;
    }

    let y = f64::from(TITLE_HEIGHT) + u32::try_from(depth).map_or(f64::from(u32::MAX), f64::from) * f64::from(options.frame_height);
    document = document.add(frame_rectangle(label, child_x, y, child_width, options));
    if label_fits(label, child_width, options.font_size) {
      document = document.add(frame_label(label, child_x, y, options));
    }
    document = render_children(document, child, depth.saturating_add(1), child_x, child_width, options);
    child_x += child_width;
  }
  document
}

fn frame_rectangle(label: &str, x: f64, y: f64, width: f64, options: &ValidatedOptions<'_>) -> Rectangle {
  Rectangle::new()
    .set("class", "sample-frame")
    .set("x", x)
    .set("y", y)
    .set("width", width)
    .set("height", options.frame_height)
    .set("fill", color_for_label(label))
    .set("stroke", "#ffffff")
    .set("stroke-width", 0.5)
}

fn frame_label(label: &str, x: f64, y: f64, options: &ValidatedOptions<'_>) -> Text {
  Text::new(label)
    .set("x", x + TEXT_PADDING_X)
    .set("y", y + f64::from(options.frame_height.saturating_sub(4)))
    .set("font-size", options.font_size)
    .set("font-family", options.font_family)
    .set("fill", "#111111")
}

fn label_fits(label: &str, width: f64, font_size: u32) -> bool {
  let character_count = u32::try_from(label.chars().count()).unwrap_or(u32::MAX);
  let estimated_width = f64::from(character_count) * f64::from(font_size) * 0.6 + TEXT_PADDING_X * 2.0;
  width >= estimated_width
}

fn color_for_label(label: &str) -> String {
  let mut hash = 0xcbf29ce484222325_u64;
  for byte in label.bytes() {
    hash ^= u64::from(byte);
    hash = hash.wrapping_mul(0x100000001b3);
  }

  let red = 120_u8.saturating_add(u8::try_from(hash & 0x5f).unwrap_or_default());
  let green = 90_u8.saturating_add(u8::try_from((hash >> 8) & 0x5f).unwrap_or_default());
  let blue = 70_u8.saturating_add(u8::try_from((hash >> 16) & 0x5f).unwrap_or_default());

  format!("#{red:02x}{green:02x}{blue:02x}")
}

#[cfg(test)]
mod tests {
  use std::collections::HashMap;
  use std::io;
  use std::time::Duration;
  use std::time::SystemTime;

  use strict_test_support::ComparisonFailure;
  use strict_test_support::Expect;
  use strict_test_support::ExpectationBatchFailure;
  use strict_test_support::PredicateFailure;
  use strict_test_support::ResultFailure;
  use strict_test_support::ensure_eq;
  use strict_test_support::ensure_expectations;
  use strict_test_support::ensure_ok;
  use strict_test_support::ensure_that;

  use super::*;
  use crate::Frames;
  use crate::frames::Symbol;
  use crate::timer::ReportTiming;

  /// Native fixture and assertion failures of tests that render a report and inspect its SVG.
  #[derive(Debug, thiserror::Error)]
  enum TestError {
    /// The flamegraph could not be rendered.
    #[error(transparent)]
    Render(#[from] ResultFailure<Error>),
    /// The rendered SVG violated a presence or absence expectation.
    #[error(transparent)]
    Svg(#[from] ExpectationBatchFailure<String, &'static str, std::vec::IntoIter<Expect<&'static str>>>),
    /// Two renders of one report differed.
    #[error(transparent)]
    Renders(#[from] ComparisonFailure<String, String>),
    /// A label was rendered a different number of times.
    #[error(transparent)]
    Occurrences(#[from] ComparisonFailure<usize, usize>),
  }

  /// Two rendered option failures, absent when the options were accepted.
  type MessageMismatch = ComparisonFailure<Option<String>, Option<String>>;

  fn symbol(name: &str) -> Symbol {
    Symbol {
      name:     Some(name.as_bytes().to_vec()),
      addr:     None,
      lineno:   None,
      filename: None,
    }
  }

  fn frames(thread_name: &str, stack_path: &[&str]) -> Frames {
    Frames {
      frames:           stack_path.iter().rev().map(|name| vec![symbol(name)]).collect(),
      thread_name:      thread_name.to_owned(),
      thread_id:        7,
      sample_timestamp: None,
    }
  }

  fn report(entries: Vec<(Frames, isize)>) -> Report {
    Report {
      data:   HashMap::from_iter(entries),
      timing: ReportTiming {
        frequency:  100,
        start_time: SystemTime::UNIX_EPOCH,
        duration:   Duration::from_millis(250),
      },
    }
  }

  fn render(report: &Report) -> Result<String> {
    let mut output = Vec::new();
    report.flamegraph(&mut output)?;
    String::from_utf8(output).map_err(|err| Error::InvalidFlamegraphOptions(err.to_string()))
  }

  fn render_with_options(report: &Report, options: &Options) -> Result<String> {
    let mut output = Vec::new();
    report.flamegraph_with_options(&mut output, options)?;
    String::from_utf8(output).map_err(|err| Error::InvalidFlamegraphOptions(err.to_string()))
  }

  #[test]
  fn default_options_match_public_contract() -> std::result::Result<(), ComparisonFailure<Options, Options>> {
    ensure_eq(
      Options::default(),
      Options {
        image_width:     Some(1200),
        frame_height:    16,
        font_size:       12,
        font_family:     "Verdana".to_owned(),
        title:           "Flamegraph".to_owned(),
        min_frame_width: 1,
      },
      "default options should be a 1200-pixel image, 16-pixel frames, 12-pixel Verdana text, the Flamegraph title and a one-pixel minimum \
       frame width",
    )
    .map(drop)
  }

  #[test]
  fn renders_report_as_svg() -> std::result::Result<(), TestError> {
    let report = report(vec![(frames("worker-thread", &["parent", "leaf"]), 3)]);

    let svg = ensure_ok(render(&report), "flamegraph should render")?;

    ensure_expectations(svg, vec![
      Expect::Present("<svg", "svg root should be present"),
      Expect::Present(DEFAULT_TITLE, "default title should be present"),
      Expect::Present("worker-thread", "thread label should be present"),
      Expect::Present("parent", "parent symbol should be present"),
      Expect::Present("leaf", "leaf symbol should be present"),
      Expect::Present("<rect", "sample rectangles should be present"),
    ])
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn default_width_is_used_when_image_width_is_none() -> std::result::Result<(), TestError> {
    let report = report(vec![(frames("worker-thread", &["parent"]), 1)]);
    let options = Options {
      image_width: None,
      ..Options::default()
    };

    let svg = ensure_ok(render_with_options(&report, &options), "flamegraph should render")?;

    ensure_expectations(svg, vec![Expect::Present(
      "width=\"1200\"",
      "none image width should use default width",
    )])
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn custom_title_and_font_options_are_rendered() -> std::result::Result<(), TestError> {
    let report = report(vec![(frames("worker-thread", &["parent"]), 1)]);
    let options = Options {
      font_size: 14,
      font_family: "monospace".to_owned(),
      title: "Custom profile".to_owned(),
      ..Options::default()
    };

    let svg = ensure_ok(render_with_options(&report, &options), "flamegraph should render")?;

    ensure_expectations(svg, vec![
      Expect::Present("Custom profile", "custom title should be rendered"),
      Expect::Present("font-family=\"monospace\"", "custom font family should be rendered"),
      Expect::Present("font-size=\"14\"", "custom font size should be rendered"),
    ])
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn renders_identical_reports_deterministically() -> std::result::Result<(), TestError> {
    let report = report(vec![
      (frames("worker-b", &["parent", "child-b"]), 2),
      (frames("worker-a", &["parent", "child-a"]), 1),
    ]);

    let first_svg = ensure_ok(render(&report), "first flamegraph should render")?;
    let second_svg = ensure_ok(render(&report), "second flamegraph should render")?;

    ensure_eq(first_svg, second_svg, "same report should render the same svg bytes")
      .map(drop)
      .map_err(TestError::from)
  }

  #[test]
  fn aggregates_stacks_with_shared_parent() -> std::result::Result<(), TestError> {
    let report = report(vec![
      (frames("worker-thread", &["parent", "child-a"]), 2),
      (frames("worker-thread", &["parent", "child-b"]), 1),
    ]);

    let rendered = ensure_ok(render(&report), "flamegraph should render")?;

    let (svg, _present) = ensure_expectations(rendered, vec![
      Expect::Present("parent", "shared parent should be rendered"),
      Expect::Present("child-a", "first child should be rendered"),
      Expect::Present("child-b", "second child should be rendered"),
    ])?;
    ensure_eq(svg.matches("parent").count(), 1, "shared parent label should render once")
      .map(drop)
      .map_err(TestError::from)
  }

  #[test]
  fn renders_sample_counts_as_proportional_widths() -> std::result::Result<(), TestError> {
    let report = report(vec![
      (frames("worker-thread", &["parent", "child-a"]), 2),
      (frames("worker-thread", &["parent", "child-b"]), 1),
    ]);
    let options = Options {
      image_width: Some(300),
      ..Options::default()
    };

    let svg = ensure_ok(render_with_options(&report, &options), "flamegraph should render")?;

    ensure_expectations(svg, vec![
      Expect::Present("width=\"300\"", "thread and shared parent should span all samples"),
      Expect::Present("width=\"200\"", "two-count child should receive two thirds of width"),
      Expect::Present("width=\"100\"", "one-count child should receive one third of width"),
    ])
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn ignores_non_positive_samples() -> std::result::Result<(), TestError> {
    let report = report(vec![
      (frames("positive-thread", &["positive-symbol"]), 1),
      (frames("zero-thread", &["zero-symbol"]), 0),
      (frames("negative-thread", &["negative-symbol"]), -1),
    ]);

    let svg = ensure_ok(render(&report), "flamegraph should render")?;

    ensure_expectations(svg, vec![
      Expect::Present("positive-thread", "positive sample should render"),
      Expect::Present("positive-symbol", "positive stack should render"),
      Expect::Absent("zero-symbol", "zero-count sample should not render"),
      Expect::Absent("negative-symbol", "negative-count sample should not render"),
    ])
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn culls_frames_below_minimum_width() -> std::result::Result<(), TestError> {
    let report = report(vec![(frames("worker-a", &["child-a"]), 1), (frames("worker-b", &["child-b"]), 1)]);
    let options = Options {
      image_width: Some(10),
      min_frame_width: 6,
      ..Options::default()
    };

    let svg = ensure_ok(render_with_options(&report, &options), "flamegraph should render")?;

    ensure_expectations(svg, vec![Expect::Absent(
      "sample-frame",
      "frames narrower than min width should be culled",
    )])
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn omits_labels_that_do_not_fit_narrow_frames() -> std::result::Result<(), TestError> {
    let long_symbol = "very_long_symbol_name_that_cannot_fit";
    let report = report(vec![(frames("worker-thread", &[long_symbol]), 1)]);
    let options = Options {
      image_width: Some(20),
      min_frame_width: 1,
      ..Options::default()
    };

    let svg = ensure_ok(render_with_options(&report, &options), "flamegraph should render")?;

    ensure_expectations(svg, vec![
      Expect::Present("sample-frame", "narrow frames should still render rectangles"),
      Expect::Absent(long_symbol, "label text should be omitted when it does not fit"),
    ])
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn renders_empty_report_as_minimal_svg() -> std::result::Result<(), TestError> {
    let svg = ensure_ok(render(&report(Vec::new())), "empty flamegraph should render")?;

    ensure_expectations(svg, vec![
      Expect::Present("<svg", "svg root should be present"),
      Expect::Present(DEFAULT_TITLE, "default title should be present"),
      Expect::Absent("sample-frame", "empty report should not contain sample rectangles"),
    ])
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn rejects_zero_image_width() -> std::result::Result<(), MessageMismatch> {
    let options = Options {
      image_width: Some(0),
      ..Options::default()
    };

    ensure_eq(
      write_report(&report(Vec::new()), Vec::new(), &options)
        .err()
        .map(|err| err.to_string()),
      Some("invalid flamegraph options: image_width must be greater than zero".to_owned()),
      "zero image width should be rejected",
    )
    .map(drop)
  }

  #[test]
  fn rejects_zero_dimensions() -> std::result::Result<(), ComparisonFailure<[Option<String>; 3], [Option<String>; 3]>> {
    let zeroed = [
      Options {
        frame_height: 0,
        ..Options::default()
      },
      Options {
        font_size: 0,
        ..Options::default()
      },
      Options {
        min_frame_width: 0,
        ..Options::default()
      },
    ];

    ensure_eq(
      zeroed.map(|options| {
        write_report(&report(Vec::new()), Vec::new(), &options)
          .err()
          .map(|err| err.to_string())
      }),
      ["frame_height", "font_size", "min_frame_width"]
        .map(|field| Some(format!("invalid flamegraph options: {field} must be greater than zero"))),
      "each zero flamegraph dimension should be rejected by name",
    )
    .map(drop)
  }

  #[test]
  fn maps_writer_failures() -> std::result::Result<(), PredicateFailure<Result<()>>> {
    let report = report(vec![(frames("worker-thread", &["parent"]), 1)]);

    ensure_that(
      report.flamegraph(FailingWriter),
      "writer failure should map to the flamegraph output error and preserve its source error",
      |outcome| {
        outcome
          .as_ref()
          .is_err_and(|error| error.to_string().contains("failed to write flamegraph SVG") && std::error::Error::source(error).is_some())
      },
    )
    .map(drop)
  }

  struct FailingWriter;

  impl io::Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
      Err(io::ErrorKind::BrokenPipe.into())
    }

    fn flush(&mut self) -> io::Result<()> {
      Ok(())
    }
  }
}
