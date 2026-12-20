# make build    the engine (Rust, release)
# make test     the Rust tests and the pytest suite
# make results  every experiment and the figures (about 12 minutes)

.PHONY: build test results clean

build:
	cd engine && cargo build --release --quiet

test: build
	cd engine && cargo test --release --quiet
	python3 -m pytest -q

results: build
	python3 experiments/run_all.py

clean:
	rm -rf engine/target artifacts
