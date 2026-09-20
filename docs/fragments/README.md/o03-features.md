## Features

- `cpp` enables the cpp demangle.
- `flamegraph` enables the flamegraph report format.
- `prost-codec` enables the pprof protobuf report format through `prost`.
- `protobuf-codec` enables the pprof protobuf report format through `protobuf` crate.
- `frame-pointer` gets the backtrace through frame pointer. **only available for nightly**

`prost-codec`/`protobuf-codec` and `frame-pointer`/`framehop-unwinder` are alternatives for normal use.
When aggregate feature checks enable alternatives together, `protobuf-codec` takes precedence over
`prost-codec`, and `framehop-unwinder` takes precedence over `frame-pointer` on supported targets.
