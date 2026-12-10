#[path = "../build_support.rs"]
mod build_support;

use build_support::BackendCfg;
use build_support::selected_backend_cfg;
use strict_test_support::ComparisonFailure;
use strict_test_support::ensure_eq;

/// What one case requires, paired with a backend selection that is absent when no backend cfg is
/// emitted.
type Selection = (&'static str, Option<BackendCfg>);

struct BackendFeatures {
  framehop:      bool,
  frame_pointer: bool,
}

struct BackendSelectionCase {
  target_arch:      &'static str,
  target_os:        &'static str,
  features:         BackendFeatures,
  expected_backend: Option<BackendCfg>,
  context:          &'static str,
}

#[test]
fn selects_backend_cfg_from_target_and_enabled_features() -> Result<(), ComparisonFailure<Vec<Selection>, Vec<Selection>>> {
  let cases = [
    BackendSelectionCase {
      target_arch:      "x86_64",
      target_os:        "linux",
      features:         BackendFeatures {
        framehop:      true,
        frame_pointer: false,
      },
      expected_backend: Some(BackendCfg::Framehop),
      context:          "framehop feature should select framehop backend on supported linux targets",
    },
    BackendSelectionCase {
      target_arch:      "aarch64",
      target_os:        "macos",
      features:         BackendFeatures {
        framehop:      true,
        frame_pointer: false,
      },
      expected_backend: Some(BackendCfg::Framehop),
      context:          "framehop feature should select framehop backend on supported macos targets",
    },
    BackendSelectionCase {
      target_arch:      "x86_64",
      target_os:        "linux",
      features:         BackendFeatures {
        framehop:      true,
        frame_pointer: true,
      },
      expected_backend: Some(BackendCfg::Framehop),
      context:          "framehop backend should take precedence when both backend features are enabled and supported",
    },
    BackendSelectionCase {
      target_arch:      "x86_64",
      target_os:        "linux",
      features:         BackendFeatures {
        framehop:      false,
        frame_pointer: true,
      },
      expected_backend: Some(BackendCfg::FramePointer),
      context:          "frame-pointer feature should select frame-pointer backend when framehop is disabled",
    },
    BackendSelectionCase {
      target_arch:      "riscv64",
      target_os:        "linux",
      features:         BackendFeatures {
        framehop:      true,
        frame_pointer: true,
      },
      expected_backend: Some(BackendCfg::FramePointer),
      context:          "frame-pointer backend should be used when framehop is enabled but unsupported for the target arch",
    },
    BackendSelectionCase {
      target_arch:      "loongarch64",
      target_os:        "freebsd",
      features:         BackendFeatures {
        framehop:      false,
        frame_pointer: true,
      },
      expected_backend: Some(BackendCfg::FramePointer),
      context:          "frame-pointer backend support should depend on target arch rather than target os",
    },
    BackendSelectionCase {
      target_arch:      "x86_64",
      target_os:        "linux",
      features:         BackendFeatures {
        framehop:      false,
        frame_pointer: false,
      },
      expected_backend: None,
      context:          "disabled backend features should not emit a backend cfg",
    },
    BackendSelectionCase {
      target_arch:      "wasm32",
      target_os:        "unknown",
      features:         BackendFeatures {
        framehop:      true,
        frame_pointer: true,
      },
      expected_backend: None,
      context:          "unsupported target arch should not emit a backend cfg",
    },
    BackendSelectionCase {
      target_arch:      "x86_64",
      target_os:        "freebsd",
      features:         BackendFeatures {
        framehop:      true,
        frame_pointer: false,
      },
      expected_backend: None,
      context:          "framehop-only builds should not fall back to frame-pointer when frame-pointer feature is disabled",
    },
  ];

  ensure_eq(
    cases
      .iter()
      .map(|case| {
        let selected = selected_backend_cfg(
          case.target_arch, case.target_os, case.features.framehop, case.features.frame_pointer,
        );
        (case.context, selected)
      })
      .collect::<Vec<_>>(),
    cases
      .iter()
      .map(|case| (case.context, case.expected_backend))
      .collect::<Vec<_>>(),
    "each target and feature combination should select its expected backend cfg",
  )
  .map(drop)
}

#[test]
fn backend_cfgs_expose_expected_cargo_directives() -> Result<(), ComparisonFailure<[&'static str; 2], [&'static str; 2]>> {
  ensure_eq(
    [
      BackendCfg::Framehop.cargo_cfg_directive(),
      BackendCfg::FramePointer.cargo_cfg_directive(),
    ],
    [
      "cargo:rustc-cfg=pprof_framehop_backend",
      "cargo:rustc-cfg=pprof_frame_pointer_backend",
    ],
    "framehop and frame-pointer backends should each emit their own cfg directive",
  )
  .map(drop)
}
