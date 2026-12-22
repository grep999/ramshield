.PHONY: test bench test-xdp

test:
	./scripts/claim_guard.sh
	cargo test

test-xdp:
	cargo test --workspace --features xdp

bench:
	cargo bench
