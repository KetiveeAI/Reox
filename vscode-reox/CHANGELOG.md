## [1.3.2] - 2026-12-26

### Fixed
- The package now contains the language client library. 1.3.0 and 1.3.1 were packaged without it and
  could not start; neither was published.

### Changed
- Highlighting and completion know `as`, `ref`, `weak` and `throws`.
- Needs VS Code 1.82 or newer, which the language client library already required.
- The package no longer carries the TypeScript source, source maps or build settings.
- Open VSX releases are published by the `Release` workflow (target `extension`) with trusted
  publishing; no access token is stored.
- The same workflow run also publishes to the Visual Studio Marketplace, with the publisher's token
  from the repository secret `VSCE_PAT` (added after 1.3.2 was released).

---

## [1.3.1] - 2026-11-08

### Added
- **REOX Obsidian Purple** dark theme with espresso-black surfaces and purple syntax accents.
- **REOX Ketivee Light** theme with high-contrast dark text and the purple/blue palette from the project logo.

### Updated
- Registered both themes in the extension and updated release metadata to 1.3.1.

### Changed
- Aligned completion and syntax token lists with reoxc 1.1.1: `variant`, `nil`, `maybe`, and supported sized integer types (`i8` through `u64`, plus `usize`).
- Removed legacy tokens and type spellings that the current lexer does not define.
- Documented the compiler version targeted by this extension.

---

## [1.3.0] - 2026-10-26

### Added
- **Language server client**: the extension now starts `reox-lsp` (from `reox.languageServer.path`
  or `PATH`) for `.rx` / `.reox` files and gets real diagnostics from the compiler front end,
  hover with signatures, inferred `let` types and `///` docs, go to definition, document
  outline and completion of symbols in scope plus `stdlib/prelude.rx` externs
- **Reox: Format Document** command and a document formatting provider backed by
  `reoxc fmt --stdin` (works with Format On Save); `reox.reoxcPath` selects the compiler
- **Reox: Restart Language Server** command
- Settings: `reox.languageServer.enabled`, `reox.languageServer.path`,
  `reox.languageServer.preludePath`, `reox.reoxcPath`, `reox.trace.server`

### Changed
- The built-in keyword/stdlib completion and hover tables are now a fallback used only when
  `reox-lsp` is not available
- Activation is `onLanguage:reox` instead of eager

---

## [1.2.3] - 2026-04-25

### Added
- **String Interpolation**: `\(expr)` syntax highlighting inside strings
- **Variant keyword**: `variant` now highlighted as a declaration keyword
- **Binary literals**: `0b1010` syntax highlighted as numeric constants

### Fixed
- String interpolation now uses proper TextMate begin/end scope for `\(...)`
- Grammar aligned with reoxc v1.1.1 compiler features

---

## [1.2.1] - 2026-02-20

### Changes
- Package manager integration: `reoxc pkg` commands
- Updated standard library documentation
- Stability improvements for syntax highlighting
- Theme and snippet updates

# Change Log

All notable changes to the REOX Language extension.

## [1.1.0] - 2026-01-20 (Pre-release)

### Added

- **Protocol/Extension/Typealias**: Full syntax highlighting for `protocol`, `extension`, and `typealias` declarations
- **Gesture Language**: Syntax highlighting for REOX gesture system (`gesture`, `on_tap`, `on_pan`, `on_swipe`, `on_pinch`, `on_rotate`)
- **Loop Statement**: Added `loop` keyword for infinite loops
- **Bitwise Operators**: Syntax highlighting for `~`, `^`, `<<`, `>>` bitwise operations
- **Null Coalescing**: Highlighting for `??` and `?.` optional chaining operators
- **Increment/Decrement**: Support for `++` and `--` operators
- **Extended IntelliSense**: Completions for 70+ keywords, types, and built-in functions
- **Enhanced Hover Docs**: Rich documentation for 30+ language constructs
- **Animation Functions**: Completions for `animate_*` functions (fade, slide, scale, rotate, pulse, bounce)
- **Color Functions**: Extended support for `color_lighten`, `color_darken`, `color_blend`, `color_hsl`

### Fixed

- Correct scoping for `where` clause (now control flow, not other)
- `maybe` moved to constants (optional type marker)
- `effect` added as a modifier keyword
- Improved operator precedence in syntax grammar

### Compatibility

- Works with VS Code 1.60.0 through 1.108.x (latest stable)

---

## [1.0.5] - 2026-01-18

### Fixed

- Minor syntax grammar fixes

## [1.0.4] - 2026-01-18

## [1.0.3] - 2026-01-18

### Fixed

- Updated license to Apache 2.0 to match language core
- Fixed overview icon visibility on Open VSX Registry

## [1.0.2] - 2026-01-18

### Added

- Async/await syntax highlighting (`async fn`, `await`)
- Error handling keywords (`guard`, `defer`, `try`, `catch`, `throw`)

### Fixed

- README icon now displays correctly on VS Marketplace

## [1.0.1] - 2026-01-15

### Fixed

- Minor syntax highlighting improvements

## [1.0.0] - 2026-01-12

### Added

- Initial release
- Syntax highlighting for `.reox` files
- REOX Dark theme
- Code snippets for common patterns
- Language configuration (brackets, comments, folding)

### Syntax Support

- Keywords: `fn`, `let`, `struct`, `kind`, `layer`, `panel`, `action`, `signal`, `emit`
- Control flow: `if`, `else`, `while`, `for`, `match`, `when`, `return`
- Types: primitives, sized types, custom types
- UI functions: `vstack`, `hstack`, `button`, `text`, `slider`, etc.
- Color functions: `color_rgba`, `color_blend`, `color_lighten`, etc.
- Animation functions: `animate_fade_in`, `animate_slide_in`, etc.
- Attributes: `@Bind`, `@State`, etc.
