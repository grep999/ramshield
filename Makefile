.PHONY: test bench

test:
	./scripts/claim_guard.sh
	cargo test

bench:
	cargo bench
