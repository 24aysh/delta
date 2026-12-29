# Delta. `make` builds the optimized editor and puts it into dist. It works on Linux and Windows.

CARGO ?= cargo
ARGS  ?=

.DEFAULT_GOAL := build
.PHONY: build run dev test bench lint fmt check install update uninstall package clean help

build: ## Compile the release binary into dist
run: ## Build and start it; pass a folder with ARGS="path"
dev: ## Start a debug build
test: ## Run the tests
bench: ## Measure frame times and memory without a window
lint: ## Check formatting and run clippy
fmt: ## Format the code
check: ## Everything that has to pass before a change is done
install: ## Install for this user with a menu entry; PREFIX="path" for another place
update: ## Get the newest version from GitHub and install it
uninstall: ## Remove what `make install` added
package: ## Pack the downloads for the website; on Linux, needs Docker
clean: ## Delete build output
help: ## List the targets

dev:
	$(CARGO) run -- $(ARGS)

test:
	$(CARGO) test --locked

bench:
	$(CARGO) run --release --locked --example perf

lint:
	$(CARGO) fmt --check
	$(CARGO) clippy --all-targets --locked -- -D warnings

fmt:
	$(CARGO) fmt

check: lint test

# A make of its own for the second step, because the first one may bring a newer Makefile. Without
# --ff-only, git could merge into work of your own, and that would be installed.
update:
	git pull --ff-only
	$(MAKE) install

ifeq ($(OS),Windows_NT)

# The same for cmd.exe and for the sh.exe that make uses if it finds one.
WINDOWS := powershell -NoProfile -ExecutionPolicy Bypass -File scripts/windows.ps1
ifdef PREFIX
INTO := -Prefix "$(PREFIX)"
endif

build:
	$(WINDOWS) build

run:
	$(WINDOWS) run $(ARGS)

install:
	$(WINDOWS) install $(INTO)

uninstall:
	$(WINDOWS) uninstall $(INTO)

clean:
	$(WINDOWS) clean

help:
	@$(WINDOWS) help

else

PREFIX ?= $(HOME)/.local
BIN    := dist/delta

# The folder can be set with CARGO_TARGET_DIR or in Cargo's own settings, hence the question.
build:
	$(CARGO) build --release --locked --bin delta
	@mkdir -p dist
	@target=$$($(CARGO) metadata --format-version 1 --no-deps --locked \
		| sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p') \
		&& install -m 755 "$$target/release/delta" $(BIN).new && mv -f $(BIN).new $(BIN)
	@echo "Built $(BIN) ($$(du -h $(BIN) | cut -f1))"

run: build
	./$(BIN) $(ARGS)

# The menu entry gets the full path: not every desktop has ~/.local/bin in its PATH.
install: build
	install -Dm 755 $(BIN) "$(DESTDIR)$(PREFIX)/bin/delta"
	install -Dm 644 assets/delta.svg "$(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/delta.svg"
	install -Dm 644 assets/delta.desktop "$(DESTDIR)$(PREFIX)/share/applications/delta.desktop"
	@PROGRAM="$(PREFIX)/bin/delta" awk 'BEGIN { program = ENVIRON["PROGRAM"] } \
		/^Exec=/ && program ~ /^\// { print "Exec=\"" program "\" %F"; next } { print }' \
		assets/delta.desktop > "$(DESTDIR)$(PREFIX)/share/applications/delta.desktop"

uninstall:
	rm -f "$(DESTDIR)$(PREFIX)/bin/delta"
	rm -f "$(DESTDIR)$(PREFIX)/share/icons/hicolor/scalable/apps/delta.svg"
	rm -f "$(DESTDIR)$(PREFIX)/share/applications/delta.desktop"

package:
	scripts/package.sh

clean:
	$(CARGO) clean
	rm -rf dist

help:
	@grep -E '^[a-z]+:.*## ' $(MAKEFILE_LIST) | sed -E 's/^([a-z]+):.*## /  \1\t/' | expand -t 14

endif
