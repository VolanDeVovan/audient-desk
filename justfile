default:
    @just --list

# Everything a commit must pass.
check:
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test -q
