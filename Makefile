.DEFAULT_GOAL := help

DEV_DATA_DIR ?= /tmp/termon-dev
# The artwork the app icon is cut from, and how: the share of the shorter
# side to keep and the vertical centre (0 = top) of that square.
ICON_SOURCE ?= assets/Neon Terminal Command Icon.png
ICON_CROP ?= 0.86 0.48

.PHONY: help run dev release build bundle dmg dmg-universal package-linux icons test fmt fmt-check lint check clean-dev clean

help: ## Show available targets
	@grep -E '^[a-zA-Z_-]+:.*?## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-10s\033[0m %s\n", $$1, $$2}'

run: ## Run the app with your real data
	cargo run

dev: ## Run the app with a throwaway data folder (DEV_DATA_DIR)
	TERMON_DATA_DIR=$(DEV_DATA_DIR) cargo run

release: ## Run an optimized build
	cargo run --release

build: ## Build an optimized binary (target/release/termon)
	cargo build --release

bundle: build ## Build Termon.app with the app icon (macOS, target/release)
	scripts/bundle-macos.sh

dmg: ## Build a DMG for this Mac's architecture (target/dist)
	scripts/package-macos.sh

dmg-universal: ## Build a universal (Apple silicon + Intel) DMG
	scripts/package-macos.sh universal

package-linux: ## Build .deb, AppImage and .tar.gz (Linux x86_64, target/dist)
	scripts/package-linux.sh all

icons: ## Regenerate assets/app icons from ICON_SOURCE (macOS)
	swift scripts/make-app-icon.swift "$(ICON_SOURCE)" assets/app/icon-1024.png $(ICON_CROP)
	rm -rf target/AppIcon.iconset && mkdir -p target/AppIcon.iconset
	for s in 16 32 128 256 512; do \
		sips -z $$s $$s assets/app/icon-1024.png --out target/AppIcon.iconset/icon_$${s}x$${s}.png >/dev/null; \
		sips -z $$((s*2)) $$((s*2)) assets/app/icon-1024.png --out target/AppIcon.iconset/icon_$${s}x$${s}@2x.png >/dev/null; \
	done
	iconutil -c icns target/AppIcon.iconset -o assets/app/AppIcon.icns
	sips -z 512 512 assets/app/icon-1024.png --out assets/app/icon-512.png >/dev/null

test: ## Run all tests
	cargo test --workspace

fmt: ## Format all code
	cargo fmt --all

fmt-check: ## Check formatting without changing files
	cargo fmt --all --check

lint: ## Run Clippy with warnings as errors
	cargo clippy --workspace --all-targets -- -D warnings

check: fmt-check lint test ## Run everything CI should run

clean-dev: ## Delete the throwaway data folder
	rm -rf $(DEV_DATA_DIR)

clean: ## Remove build output
	cargo clean
