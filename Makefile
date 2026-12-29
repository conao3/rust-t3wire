export CARGO_BUILD_JOBS ?= 4

.PHONY: check
check:
	nix fmt -- --ci
	leanfran --lang rust sync
	cargo clippy --locked --all-targets -- -D warnings
	lake -d .leanfran/rust/workspace build LeanRustEmbed --wfail
	leankeel --output text source check-source --config leankeel.toml --paths .leanfran/rust/workspace/LeanRustGen/Embed
	git diff --exit-code -- .leanfran leanfran.manifest.json
	test -z "$$(git ls-files --others --exclude-standard -- .leanfran leanfran.manifest.json)"
	cargo test --locked

.PHONY: audit
audit:
	leanfran --lang rust sync
	lake -d audit build --wfail

.PHONY: format
format:
	nix fmt
