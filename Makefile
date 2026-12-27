.PHONY: build release install test test-verify test-shard test-units lint format clean audit gpu-browser-check runtimes conformance-agent grammar-check evals-replay evals-bless skills-check bench-smoke bench-full bench-regress

RUNTIMES := $(patsubst %/Cargo.toml,%,$(wildcard src/runtime/*/Cargo.toml))

# Roughly a third of each integration test is spent blocked rather than
# computing: the test links an executable with `cc` and then waits on the
# kernel to authorise the exec of a file that did not exist a moment ago. More
# threads than cores therefore still pay off. Override on a loaded machine:
# `make test TEST_THREADS=4`.
TEST_THREADS ?= 8

# Build every runtime static library in RELEASE. The compiler links
# `src/runtime/<name>/target/release` in preference to `target/debug`
# (see `runtime_library_dir` in src/pipeline.rs), so the release staticlib
# is the artifact that actually gets linked. Rebuilding only debug leaves a
# stale release `.a` in place — the compiler keeps linking old runtime code,
# which silently masks intrinsic changes and produces non-reproducible test
# failures. This target keeps the linked artifact fresh; `build` and `test`
# depend on it so nothing links a stale runtime.
# A `for` loop's exit status is that of its last iteration, so a failure in any
# earlier runtime would be swallowed and the recipe would report success. Every
# per-runtime command in this file is followed by `|| exit 1` to fail the recipe
# on the first broken runtime.
#
# Every runtime is built a second time with frame pointers, into
# `target/frame-pointers`, and only `miri build --profile` links that copy: a
# profiler that walks frame pointers (`perf record --call-graph fp`, macOS
# `sample`) then follows a sample taken inside the runtime back to the Miri
# code that called it, while every other build keeps the runtime it is
# measured with. Flags already in RUSTFLAGS are kept for both builds. The
# runtimes listed here must be the ones `RuntimeKind::has_frame_pointer_build`
# names in src/ast/common.rs.
#
# Every program links a runtime staticlib, and the staticlib's panic locations
# name the files it was compiled from: this clone, the cargo registry and the
# toolchain's sources, all under the home directory. A program is something its
# author hands to other people, so both builds remap that prefix to `~`. A home
# directory containing a space cannot be spelled in RUSTFLAGS and is left as is.
REMAP_HOME_RUSTFLAGS := $(if $(and $(HOME),$(filter-out /,$(HOME)),$(if $(word 2,$(HOME)),,yes)),--remap-path-prefix=$(HOME)=~)
RUNTIME_RUSTFLAGS := $(strip $(RUSTFLAGS) $(REMAP_HOME_RUSTFLAGS))
FRAME_POINTER_RUNTIMES := src/runtime/core src/runtime/gpu
FRAME_POINTER_RUSTFLAGS := $(strip $(RUNTIME_RUSTFLAGS) -C force-frame-pointers=yes)

# The reference interpreter (`miri run --interp`) loads the core runtime as a
# dynamic library. It is built into a target directory of its own and copied
# into `target/release/interp`, where no link searches: a dynamic library
# beside the staticlib would be what `-lmiri_runtime_core` links, and every
# program would then load the runtime at run time instead of carrying it.
INTERP_RUNTIME := src/runtime/core
INTERP_LIBRARY := libmiri_runtime_core.$(if $(filter Darwin,$(shell uname -s)),dylib,so)

runtimes:
	@if [ -n "$(RUNTIMES)" ]; then \
		for rt in $(RUNTIMES); do \
			echo "Building $$rt (release staticlib — the profile the compiler links)"; \
			RUSTFLAGS="$(RUNTIME_RUSTFLAGS)" cargo build --release --manifest-path "$$rt/Cargo.toml" || exit 1; \
		done; \
	fi
	@for rt in $(FRAME_POINTER_RUNTIMES); do \
		echo "Building $$rt with frame pointers (the staticlib --profile links)"; \
		RUSTFLAGS="$(FRAME_POINTER_RUSTFLAGS)" cargo build --release --manifest-path "$$rt/Cargo.toml" --target-dir "$$rt/target/frame-pointers" || exit 1; \
	done
	@echo "Building $(INTERP_RUNTIME) as the dynamic library the interpreter loads"
	@RUSTFLAGS="$(RUNTIME_RUSTFLAGS)" cargo rustc --release --lib --crate-type cdylib --manifest-path "$(INTERP_RUNTIME)/Cargo.toml" --target-dir "$(INTERP_RUNTIME)/target/interp-build"
	@mkdir -p "$(INTERP_RUNTIME)/target/release/interp"
	@cp "$(INTERP_RUNTIME)/target/interp-build/release/$(INTERP_LIBRARY)" "$(INTERP_RUNTIME)/target/release/interp/"
	@rm -f "$(INTERP_RUNTIME)/target/release/$(INTERP_LIBRARY)" "$(INTERP_RUNTIME)/target/frame-pointers/release/$(INTERP_LIBRARY)"

build: runtimes
	cargo build

release: runtimes
	cargo build --release

# Put the release compiler on PATH as a symlink into this clone. The compiler
# finds its runtime libraries and its stdlib beside the file the link points
# at, so the clone must stay where it is; `git pull && make install` updates
# it in place. Override the directory with `make install BINDIR=/usr/local/bin`.
BINDIR ?= $(HOME)/.local/bin
install: release
	@mkdir -p "$(BINDIR)"
	ln -sf "$(CURDIR)/target/release/miri" "$(BINDIR)/miri"
	@echo "Installed: $(BINDIR)/miri -> $(CURDIR)/target/release/miri"
	@case ":$$PATH:" in *":$(BINDIR):"*) ;; *) echo "Add $(BINDIR) to your PATH: export PATH=\"$(BINDIR):\$$PATH\"";; esac

# The two test binaries: `mod`, the in-process tests and the few that spawn
# the compiler, and `integration`, the programs run end to end. A pull request
# runs `mod` alone (TEST_TARGETS=mod); the merge queue and main run both.
TEST_TARGETS ?= mod integration
TEST_TARGET_FLAGS = $(addprefix --test ,$(TEST_TARGETS))

test: test-units
	cargo test $(TEST_TARGET_FLAGS) -- --test-threads=$(TEST_THREADS)

# The test binaries with the MIR verifiers on in the test process too, as CI
# runs them, so the tests that drive the pipeline in-process are verified
# along with the compiler processes the helpers spawn.
test-verify: runtimes
	MIRI_VERIFY_MIR=1 cargo test $(TEST_TARGET_FLAGS) -- --test-threads=$(TEST_THREADS)

# One slice of the test binaries, `make test-shard SHARD=2/3`, so CI can spread
# them over parallel runners. tools/test_shard.py cuts the slices from the
# binaries' own test lists, so together they run every test they hold once.
test-shard: runtimes
	python3 tools/test_shard.py $(SHARD) $(addprefix --target ,$(TEST_TARGETS)) --test-threads=$(TEST_THREADS)

# Every test outside the test binaries: the library's and the binary's unit
# tests, the doc tests, and each runtime's own suite.
test-units: runtimes
	cargo test --lib --bins -- --test-threads=$(TEST_THREADS)
	cargo test --doc
	@if [ -n "$(RUNTIMES)" ]; then \
		for rt in $(RUNTIMES); do \
			echo "Testing $$rt"; \
			cargo test --manifest-path "$$rt/Cargo.toml" || exit 1; \
		done; \
	fi

lint:
	cargo fmt -- --check
	cargo clippy -- -D warnings
	@if [ -n "$(RUNTIMES)" ]; then \
		for rt in $(RUNTIMES); do \
			echo "Linting $$rt"; \
			cargo fmt --manifest-path "$$rt/Cargo.toml" -- --check || exit 1; \
			cargo clippy --manifest-path "$$rt/Cargo.toml" --all-targets -- -D warnings || exit 1; \
		done; \
	fi

format:
	cargo fmt
	@if [ -n "$(RUNTIMES)" ]; then \
		for rt in $(RUNTIMES); do \
			echo "Formatting $$rt"; \
			cargo fmt --manifest-path "$$rt/Cargo.toml" || exit 1; \
		done; \
	fi

clean:
	cargo clean
	@if [ -n "$(RUNTIMES)" ]; then \
		for rt in $(RUNTIMES); do \
			echo "Cleaning $$rt"; \
			cargo clean --manifest-path "$$rt/Cargo.toml" || exit 1; \
		done; \
	fi

gpu-browser-check:
	@echo "Checking for tint binary (Chrome's WGSL validator)..."
	@if command -v tint >/dev/null 2>&1 || [ -n "$$MIRI_TINT" ] && [ -x "$$MIRI_TINT" ]; then \
		echo "✓ tint found"; \
		cargo test --features browser-gpu-gate --test integration browser_validation::all_demo_kernels_pass_tint; \
	else \
		echo "✗ tint not found. To enable browser-class WGSL validation:"; \
		echo "  1. Clone Dawn (Google's WebGPU implementation)"; \
		echo "     git clone https://chromium.googlesource.com/chromium/src/third_party/dawn <path>"; \
		echo "  2. Build tint:"; \
		echo "     cd <path> && cmake -DTINT_BUILD_CMD_TOOLS=ON ... && cmake --build . -t tint"; \
		echo "  3. Set MIRI_TINT=<path>/tint or add tint to PATH"; \
		echo "  4. Re-run: make gpu-browser-check"; \
		exit 1; \
	fi

# `make audit` — mechanical sweep against PRINCIPLES.md.
# Advisory (never fails the build). Use the `miri-audit` skill for graded
# scoring + proposed diffs. This target just surfaces the raw signals.
# The CPU benchmark suite (bench/CHARTER.md). The runner rebuilds the release
# compiler first and writes its records under bench/results/, which git ignores.
bench-smoke:
	python3 bench/run.py --smoke

bench-full:
	python3 bench/run.py --full --diagnose

# The nightly's comparison for a working-tree change: a smoke run judged
# against the nights on the bench-history branch.
bench-regress:
	rm -rf target/bench-history && mkdir -p target/bench-history
	git fetch --depth=1 origin bench-history && git archive FETCH_HEAD nights | tar -x -C target/bench-history || true
	mkdir -p target/bench-history/nights
	python3 bench/run.py --smoke --allow-dirty --only nbody,spectral-norm,mandelbrot,fannkuch-redux,sieve,matmul,binary-trees,wordfreq
	python3 bench/regress.py "$$(ls -td bench/results/*/ | head -n1)summary.json" target/bench-history/nights

audit:
	@echo "─── Miri principle audit (mechanical sweep) ───"
	@echo "Advisory only. For graded scoring use the miri-audit skill."
	@echo
	@echo "§3.4 — unwrap() / expect() in src/ (production panic risk):"
	@grep -rn --include='*.rs' --exclude-dir=target '\.unwrap()\|\.expect(' src/ 2>/dev/null \
		| grep -v '/tests/' \
		| grep -v '#\[cfg(test)\]' \
		| awk -F: '{print "  "$$1":"$$2}' \
		| sort -u || true
	@echo
	@echo "§5.3 — stdlib name leaks in compiler code (all of src/ except src/stdlib"
	@echo "        and src/ast/types.rs, the sanctioned single home for the name constants;"
	@echo "        comment lines filtered out). Count per file — any non-zero is a candidate"
	@echo "        for routing through the type table instead of a string literal:"
	@grep -rEn --include='*.rs' --exclude-dir=target \
		'"(List|Set|Option|Map|String|Array)"' src/ 2>/dev/null \
		| grep -v '/stdlib/' \
		| grep -v 'src/ast/types.rs:' \
		| grep -vE ':[0-9]+:[[:space:]]*///?' \
		| awk -F: '{c[$$1]++} END {for (f in c) print c[f]"\t"f}' \
		| sort -rn \
		| awk '{print "  "$$1"\t"$$2}' || true
	@echo
	@echo "§1.1 — element or scalar width computed outside ast/types.rs, which owns"
	@echo "        scalar_width, and type_checker/element_layout.rs, which owns"
	@echo "        element_layout (fails the audit): their internals called from"
	@echo "        elsewhere, and hand-written TypeKind → byte-count tables:"
	@found=$$( { grep -rEn --include='*.rs' --exclude-dir=target \
		'(inline_element_layout|inline_element_stride|inline_element_payload|scalar_element_bytes|vec_component_bytes)\(' src/ 2>/dev/null; \
		grep -rEn --include='*.rs' --exclude-dir=target \
		'TypeKind::(I8|U8|Boolean)\b[^;]*=>[[:space:]]*1\b|TypeKind::(I16|U16|F16)\b[^;]*=>[[:space:]]*2\b|TypeKind::(I32|U32|F32)\b[^;]*=>[[:space:]]*4\b|TypeKind::(I128|U128)\b[^;]*=>[[:space:]]*16\b' src/ 2>/dev/null; } \
		| grep -v '^src/ast/types.rs:' \
		| grep -v '^src/type_checker/element_layout.rs:' \
		| grep -vE ':[0-9]+:[[:space:]]*///?' \
		| awk -F: '{print "  "$$1":"$$2}' | sort -u ); \
	if [ -n "$$found" ]; then echo "$$found"; echo "  ✗ width authority violated"; exit 1; fi
	@echo
	@echo "§1.1 — codegen naming the type checker or MIR lowering (fails the audit):"
	@echo "        a backend reads MIR and mir::type_facts; comments are not code."
	@found=$$( grep -rEn --include='*.rs' 'type_checker|mir::lowering' src/codegen/ 2>/dev/null \
		| awk '{ split($$0, part, ":"); code = substr($$0, length(part[1]) + length(part[2]) + 3); \
			sub(/\/\/.*/, "", code); \
			if (code ~ /type_checker|mir::lowering/) print "  " part[1] ":" part[2] }' ); \
	if [ -n "$$found" ]; then echo "$$found"; echo "  ✗ codegen layer boundary violated"; exit 1; fi
	@echo
	@echo "§3.5 — broad '_ =>' arms in Miri-defined match sites:"
	@grep -rn --include='*.rs' --exclude-dir=target '_ =>' \
		src/mir/ src/type_checker/ src/codegen/ 2>/dev/null \
		| awk -F: '{print "  "$$1":"$$2}' \
		| sort -u || true
	@echo
	@echo "§3.3 — section banner comments (file-too-big smell):"
	@grep -rEn --include='*.rs' --exclude-dir=target \
		'^[[:space:]]*//[[:space:]]*[─-]{3,}' src/ 2>/dev/null \
		| awk -F: '{print "  "$$1":"$$2}' \
		| sort -u || true
	@echo
	@echo "§3.3 — planning-doc comment rot (§/task/milestone refs):"
	@grep -rEn --include='*.rs' --exclude-dir=target \
		'//.*((§[0-9]+\.[0-9]+)|(task [0-9])|(milestone [0-9]))' src/ 2>/dev/null \
		| awk -F: '{print "  "$$1":"$$2}' \
		| sort -u || true
	@echo
	@echo "§3.5 — internal planning vocabulary in tracked files (fails the audit):"
	@echo "        task, milestone, design, feature, round and claim ids; see the allow-list"
	@echo "        in tools/check_planning_vocabulary.py for the domain names it permits:"
	@python3 tools/check_planning_vocabulary.py
	@echo
	@echo "Agent guide — AGENTS.md stays under 200 lines and every file it routes to exists"
	@echo "        (fails the audit; see tools/check_agent_guide.py):"
	@python3 tools/check_agent_guide.py
	@echo
	@echo "§1.4 — cross-layer imports (fails the audit): codegen reading AST expressions,"
	@echo "        a verifier importing the pass it checks, the type checker reading"
	@echo "        runtime_fns; the allow-list in tools/check_layering.py names the known"
	@echo "        debt. Also lists every 'Placement exception:' comment, for review:"
	@python3 tools/check_layering.py
	@echo
	@echo "§5.3 — type-name constants compared in compiler code (fails the audit on a"
	@echo "        constant with no stated reason; see tools/check_type_name_constants.py):"
	@python3 tools/check_type_name_constants.py
	@echo
	@echo "§1.4 — ratchet (fails the audit): the advisory counts below may not grow past"
	@echo "        tools/audit_baseline.json; lower the baseline with --update, never raise it:"
	@python3 tools/check_audit_ratchet.py
	@echo
	@echo "§4.3 — panic(...) inside src/stdlib/**/*.mi (stdlib must not panic):"
	@grep -rn --include='*.mi' 'panic(' src/stdlib/ 2>/dev/null \
		| awk -F: '{print "  "$$1":"$$2}' \
		| sort -u || true
	@echo
	@echo "§3.1 — functions exceeding 80 lines (hard ceiling):"
	@for f in $$(find src -name '*.rs' -not -path '*/target/*' -not -path '*/tests/*'); do \
		awk -v file="$$f" '/^[[:space:]]*(pub(\([a-z]+\))? )?(const )?(async )?(unsafe )?fn / { \
			if (fn != "" && (NR - start) > 80) print "  " file ":" start ": " fn " (" (NR-start) " lines)"; \
			fn=$$0; start=NR \
		} END { \
			if (fn != "" && (NR - start) > 80) print "  " file ":" start ": " fn " (" (NR-start) " lines)" \
		}' "$$f"; \
	done 2>/dev/null || true
	@echo
	@echo "─── End audit. For graded scoring + proposed diffs, run the miri-audit skill. ───"

# Run the published agent conformance corpus (conformance/agent/) against the
# compiler. The same harness also runs as part of `make test`; this target is
# the named entry point for CI and for downstream consumers pinning a toolchain.
conformance-agent:
	cargo test --test mod conformance

# Validate the published PEG grammar (docs/grammar.peg) against the token-level
# corpus. This is the gate for grammar changes: the PEG must accept every file
# the real parser accepts and reject every file the real parser rejects.
grammar-check:
	cargo test --test mod grammar

# Replay the recorded agent transcripts under evals/ against the real compiler
# and compare what the loop cost — invocations, bytes read, bytes written —
# against evals/results/baseline.json. The same harness runs as part of
# `make test`; this target is the named entry point for working on it directly.
# It builds the runtimes first because the transcripts run and test programs,
# which link the runtime staticlib.
evals-replay: runtimes
	cargo test --test mod evals

# Re-record the baseline. Run this when a change deliberately moves what the
# loop costs, and commit the updated table alongside the change that earned it.
# A run that gets cheaper fails the gate until it is re-recorded, so the table
# stays a record of the current cost rather than a high-water mark.
evals-bless: runtimes
	MIRI_EVALS_BLESS=1 cargo test --test mod evals

# Validate agent skills: every code block in `skills/**/SKILL.md` compiles or
# fails with the expected diagnostic code. This gate prevents skills from teaching
# syntax the compiler rejects. The same harness runs as part of `make test`;
# this target is the named entry point for running it directly.
skills-check:
	cargo test --test mod skills
