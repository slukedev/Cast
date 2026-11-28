# Source this. Every Rust and Xcode artifact goes under one build root.
# SSD names that root, for example SSD=/Volumes/slukedev to keep builds on an external disk; then CARGO_HOME
# and RUSTUP_HOME move there too. Without SSD the root is .cache in the repository and the toolchain
# stays where it is installed. Values already set in the environment win, so a second checkout or
# agent can use its own target directory.
if [[ -n ${SSD:-} ]]; then
  export CARGO_HOME=${CARGO_HOME:-$SSD/cargo-home}
  export RUSTUP_HOME=${RUSTUP_HOME:-$SSD/rustup}
else
  SSD=${${(%):-%x}:A:h:h}/.cache
fi
export SSD
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$SSD/Cast-build/rust-target}
export DERIVED_DATA=${DERIVED_DATA:-$SSD/DerivedData/Cast}
export TMPDIR=${TMPDIR:-$SSD/tmp}
mkdir -p "$CARGO_TARGET_DIR" "$DERIVED_DATA" "$TMPDIR"
export MACOSX_DEPLOYMENT_TARGET=26.0
[[ -n ${CARGO_HOME:-} ]] && export PATH="$CARGO_HOME/bin:$PATH"
