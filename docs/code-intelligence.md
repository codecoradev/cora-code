---
title: Code Intelligence & Brain Mode
---

# Code Intelligence & Brain Mode

Cora includes a built-in symbol index, call graph, and hybrid semantic search engine. No external services required — everything runs locally.

## Quick Start

```bash
# 1. Index your project (extracts symbols, builds vector index)
cora index

# 2. Search symbols (keyword)
cora explore "authenticate"

# 3. Semantic search (hybrid: keyword + text + vector + graph)
cora brain "error handling pattern"

# 4. Trace call chains
cora trace main

# 5. View architecture overview
cora arch
```

## Indexing

### `cora index`

Scans your project, extracts symbol definitions (functions, structs, enums, traits, etc.), and builds:

| Component | Technology | Storage |
|-----------|-----------|---------|
| Symbol table (regex) | Regex extractors (18 languages) | SQLite FTS5 |
| Symbol table (AST) | Tree-sitter grammars (13 languages: 12 grammars plus Svelte through TypeScript, enabled by default) | SQLite FTS5 |
| Vector embeddings | Code embedding model `potion-code-16M-v2` (256d) | One quantized vecq file per project |
| Call graph | Regex scope tracking + tree-sitter AST edges | SQLite `edges` table |

```bash
cora index              # Index current project (incremental)
cora index --rebuild    # Drop and re-index from scratch
cora index --stats     # Show index statistics
cora index --watch     # Watch for file changes and auto-update
cora index --prune     # Remove symbols from deleted files
```

### Supported Languages

Cora extracts symbols using two strategies — **regex** (always available) and **tree-sitter AST** (enabled by default in release builds; can be disabled at build time):

| | Regex Extraction | AST (Tree-sitter) |
|--|-----------------|-------------------|
| **Rust** | ✅ | ✅ |
| **Go** | ✅ | ✅ |
| **Python** | ✅ | ✅ |
| **TypeScript/TSX** | ✅ | ✅ |
| **Svelte** | ✅ | ✅ (via TypeScript) |
| **Java** | ✅ | ✅ |
| **C** | ✅ | ✅ |
| **C++** | ✅ | ✅ |
| **C#** | ✅ | ✅ |
| **Ruby** | ✅ | ✅ |
| **PHP** | ✅ | ✅ |
| **Scala** | ✅ | ✅ |
| **JavaScript** | ✅ | ✅ |
| **Swift** | ✅ | — |
| **Kotlin** | ✅ | — |
| **Dart** | ✅ | — |
| **Lua** | ✅ | — |
| **Zig** | ✅ | — |

**Regex-only** languages work out of the box. Tree-sitter AST extraction is **enabled by default** in normal builds (`default = ["tree-sitter"]` in `Cargo.toml`); only minimal/no-default-feature builds fall back to regex-only. To explicitly enable it:

```bash
cargo install --git https://github.com/codecoradev/cora-code --features tree-sitter
```

### Multi-Project Index

All projects share a **single global database**:

```
~/.codecora/cora-code/
├── cora.db               # SQLite — symbols, FTS5 index, call edges
├── vectors/              # one quantized vecq file per project: <project id>.<model>.vecq
└── models/               # the code embedding model, unpacked from the release binary or downloaded once
```

Index multiple repos and they all become searchable from any directory:

```bash
cd ~/repos/my-api && cora index        # Index Go project
cd ~/repos/my-app && cora index        # Index Flutter project
cd ~/repos/my-lib && cora brain "auth" # Results from ALL indexed projects
```

### Environment Override

```bash
CODECORA_HOME=/custom/path cora index  # Use custom data directory
```

## Search Commands

### `cora explore` — Keyword Search

FTS5 full-text search over symbol names and signatures.

```bash
cora explore "authenticate"         # Search by name
cora explore --kind function        # Filter by symbol kind
cora explore --language rust        # Filter by language
cora explore --limit 20              # Max results
cora explore --json                 # JSON output
```

### `cora brain` — Hybrid Semantic Search

Combines four search signals into ranked results via **Reciprocal Rank Fusion (RRF, k=10)**:

| Signal | Engine | What it finds |
--------|--------|--------------|
| FTS5 | SQLite keyword match | Exact name/signature matches |
| Text (counts twice) | SQLite full-text match with word stems | Words in the body of a symbol and the comment above it |
| Vector KNN | vecq scan of the project's own vector file (cosine) | Semantically similar code |
| Graph BFS | Call graph traversal | Related symbols (callers/callees) |

For a question (more than one word) the order also takes into account that:

- **Test code counts half**. The name of a test describes behaviour, so it would often come before the code it tests. To find a test, use the word `test` in the question or at least three words that are all in its name.
- **Matches in one file support each other.** A match gets part of the scores of the next three in its file.
- **A rare word counts more** than one that is in many names.

```bash
cora brain "error handling"              # Top 20 results
cora brain "TokenEmbedding" --json       # JSON output
cora brain "parsing" --limit 10          # Custom limit
```

#### JSON Output

```json
[
  {
    "symbol_id": 935,
    "name": "normalize_error_handling",
    "kind": "function",
    "file": "src/engine/debt_tracker.rs",
    "line": 685,
    "score": 0.0909,
    "signals": ["fts"]
  }
]
```

The `signals` field shows which search signals matched: `"fts"`, `"text"`, `"vector"`, `"graph"`, or combinations like `["fts", "vector"]`.

#### Embedding Engine

Cora embeds every symbol (its name and signature) locally, with no API key and no GPU, using one model: `potion-code-16M-v2`, a static code model (256 dimensions, MIT). Tokens are looked up in a learned table and averaged. It is inside the release binaries (33.5 MB; a `cargo install` build downloads it once) and used offline; it finds the right function from a description clearly more often than keyword search alone.

When the model is not available (offline before the first download, `CORA_EMBED_OFFLINE=1`, a blocked network) there is no substitute embedding: the vector signal is off and `cora brain` answers from the other signals, with a warning that says so. `brain.embedding: off` chooses that on purpose.

```yaml
# .cora.yaml
brain:
  embedding: auto   # auto | off
```

**Why this model.** It was chosen by measurement, on 1,639 queries (hand-written questions and doc comments of this repository, of 8 other Rust crates and of the Python standard library) with the documents cora indexes (name and signature). Alone it beat keyword search by +0.07 to +0.12 in MRR@10, with intervals that exclude zero on every set, and fused with keyword search at full weight it is better by +0.04 to +0.09. The embeddings it replaced (a hashing trick and a distilled 768-dimension table) were neutral on this repository and harmful elsewhere (down to -0.09), so they were removed (#751) instead of being kept as a fallback. On `cora brain` itself, on this repository, MRR@10 rose from 0.22 to 0.32 (hand-written questions) and from 0.39 to 0.52 (doc comments).

Embedding is cheap: tens of thousands of symbols per second on a few CPU cores, about 80 MB of memory for the model, and 256-dimensional vectors (about 1 KB per symbol).

#### Where it is stored

| What | Where |
|---|---|
| Symbols, edges, call graph, review history, per-project embedding metadata (model, dimensions, time) | SQLite database `cora.db` in the data directory (`~/.codecora/cora-code/`) |
| Keyword index | An FTS5 virtual table in the same database |
| Text index | A second FTS5 table: the words of each symbol's body and comments with their positions, not the source itself. At most 32 KB of text per symbol |
| Vectors | One quantized (vecq) file per project and model in `vectors/`: `<project id>.potion-code-v2.vecq`, keyed by the symbol's database id. Rebuilt from the project's symbols and replaced atomically after every index run that changed them, so it never holds a vector of a symbol that is gone, and deleted with the project |
| The model | `models/potion-code-16M-v2/` in the data directory |

**Nothing is written inside your project.** The database, the vector files, the model and the scan cache all live in the data directory (`~/.codecora/cora-code/`, or `CODECORA_HOME`), under the project's database id, so `git status` stays clean after `cora index` and there is nothing to add to `.gitignore`. The only files cora puts in a project are the ones you ask for: `.cora.yaml` and the pre-commit hook from `cora init`.

A search embeds the question, scans the current project's vector file for the nearest symbols (no other project's vectors are read), and fuses them with the keyword, text and graph results by reciprocal rank fusion.

**Why one file per project.** A single shared index let other projects crowd the current one out of the candidates (on 176 projects the vector signal lost 11 to 29% of its MRR and up to a quarter of the queries found no candidate), never freed the vectors of deleted symbols, and had to be read into memory by every process (+148 MB at 127,000 vectors). One vecq file per project matches the exact ceiling at every size measured, is 4.3 times smaller, loads in 0.1 ms and re-indexes in a few milliseconds. A query scans the file: about 0.06 ms for a typical project, 2 ms at 20,000 symbols and 13 ms at 127,000.

#### Where it is used

- `cora brain` and the MCP tool `cora.brain_search`: the full hybrid, for questions in words.
- `cora explore` with a multi-word query: the keyword results, completed with a separate block of matches by meaning (`--no-semantic` turns it off; `--json` marks each result `via: keyword | semantic`).
- `cora review`: related code and tests found for the changed symbols.

## Call Graph Commands

### `cora callers` — Who Calls This?

Find all symbols that call a given symbol.

```bash
cora callers "authenticate"    # Who calls authenticate?
cora callers --json            # JSON output
cora callers --limit 50        # Max results
```

### `cora impact` — What Breaks?

Analyze the blast radius of changing a symbol.

```bash
cora impact "parse_response"          # What depends on this?
cora impact "parse_response" --depth 3  # 3 levels up the call graph
cora impact --json                     # JSON output
```

### `cora trace` — Call Chain Tracing

Trace execution paths through the call graph.

```bash
cora trace "main"                    # Trace outward (callees)
cora trace "handle_request" --direction incoming  # Trace inward (callers)
cora trace "process" --depth 4         # Limit traversal depth
cora trace --json                     # JSON output
```

Requires schema v3 edges table. Cora uses tree-sitter AST-based edge extraction for more accurate call graphs (enabled by default). Regex-only builds (no-default-features) still generate edges via scope tracking.

### Call Graph Semantics & Limitations

**Cross-file and multi-level.** The call graph is stored per-edge with file and line, and `impact`/`trace` traverse it with BFS plus cycle protection. A caller three abstraction layers away from the symbol — through any number of intermediate files — is reachable by raising `--depth` (see [Impact Depth Guidance](/configuration#impact-depth-guidance)).

**Cross-project fallback.** If a symbol has no callers in the current project's scope, `cora callers` automatically falls back to a lookup across **all indexed projects** and reports which project each match came from. Useful when a symbol is defined in one repo and consumed from another (e.g. a shared crate consumed via workspace or git dependency).

**Languages.** Every language with AST support in the table above gives calls from functions and methods. `self.f()`, `this.f()` and `Type.f()` are tied to the class; a method that the class inherits, and a call on any other value, has an unknown type and is shown for every `Type::f` query (use `--strict` to leave those out). Two kinds of calls are not recorded: code outside any function (a script's top level, a test callback such as `it("..", () => { .. })`), and Scala methods called without parentheses.

**Static analysis — what it cannot see.** Edges are extracted statically, so they can be missing for:

- **Dynamic dispatch** — trait objects (`dyn Trait`), virtual/interface calls. The concrete callee is only known at runtime.
- **Callbacks and function pointers** — a function passed as an argument and invoked elsewhere has no direct edge to its eventual call-site.
- **Reflection / string-based dispatch** — unresolvable statically by definition.

In these cases the traversal chain can end early, and `cora impact` may under-report the blast radius. For dynamic-dispatch-heavy code, treat the call graph as a lower bound and confirm with tests or manual tracing.

```bash
# Build with tree-sitter for best call graph accuracy
cargo install --git https://github.com/codecoradev/cora-code   # tree-sitter included by default
cora index --rebuild  # Re-index to get AST edges
```

### `cora arch` — Architecture Overview

Display a high-level view of the codebase structure.

```bash
cora arch          # Human-readable overview
cora arch --json   # JSON output
```

Shows: module breakdown, edge types (calls, imports), and top connector symbols.

### `cora dead-code` — Dead Code Detection

Find functions and methods that have zero callers — candidates for removal.

```bash
cora dead-code                     # Find dead functions
cora dead-code --include-tests     # Include test functions (test_*, *_test)
cora dead-code --min-lines 10      # Filter out tiny functions
cora dead-code --json              # JSON output
```

> **Tip:** Use `analysis.entry_point_patterns` in `.cora.yaml` to mark entry points (e.g. `*Handler`, `main`) so they're not flagged as dead code.

Outside Rust, a function counts as dead only when its name is mentioned nowhere else in the indexed files, so callbacks, exports and functions named in a configuration file are not reported. A function with the same name as something else in use is therefore missed. Functions that a decorator or annotation hands to a framework (`@app.get("/")`, `@GetMapping`) and the exported names of a Go package are skipped as well; `--include-public` brings the Go names back.

To keep a single function out of the results, write `cora: keep` in a comment on its definition line or directly above it:

```rust
// Called from the FFI side. cora: keep
fn on_native_event() { /* ... */ }
```

`cora scan` and `cora review` report the same functions as `index-dead-code`, with the same rules.

### `cora query` — Code Graph Query

Query the call graph with simple pattern syntax.

```bash
cora query "main -> *"             # What does main call?
cora query "* -> authenticate"     # What calls authenticate?
cora query "authenticate"          # Both: what it calls and what calls it
cora query --limit 100 "main -> *"
```

Pattern syntax: `source -> target`, where each side can be a symbol name or `*` (wildcard). `target <- source` means the same.

### `cora routes` — HTTP Route Listing

List detected HTTP routes from framework annotations. Supports Axum, Actix, Express, FastAPI, Flask, and Go (net/http, gin, echo, chi).

```bash
cora routes                        # All routes
cora routes --method GET           # Filter by HTTP method
cora routes --prefix /api          # Filter by path prefix
cora routes --json                 # JSON output
```

## Test Impact Analysis

### `cora affected`

Find tests that are impacted by changed files.

```bash
cora affected                              # From git diff
cora affected src/auth.rs src/api.rs      # Specific files
cora affected --stdin                      # Pipe from git diff --name-only
cora affected --filter "*test*"            # Custom test file pattern
cora affected --json                       # JSON output
```

## MCP Integration

All code intelligence features are available as MCP tools for AI coding agents:

| Tool | Description |
|------|-------------|
| `cora.search_symbols` | FTS5 symbol search |
| `cora.find_callers` | Find callers of a symbol |
| `cora.find_impact` | Impact analysis |
| `cora.find_affected_tests` | Test impact analysis |
| `cora.index_status` | Index statistics |
| `cora.brain_search` | Hybrid semantic search |
| `cora.get_project_info` | Project metadata & config |
| `cora.get_memory` | Review memory recall |

The tools that read the index pick up new, changed and deleted files before they answer, so an agent sees the code it just wrote. They check at most every 0.5 seconds, so a file written right after a query shows up in the next query after that. The project must have been indexed once with `cora index`. The result ends with a note when the index was not refreshed: `context_chain.auto_index` is `false`, another process keeps the database locked, or the index was built with ignore settings from the global config or `--config`, which the MCP server does not read.

## Data Directory

```
~/.codecora/cora-code/
├── cora.db               # SQLite database (renamed from graph.db in v0.9)
│   ├── projects         # One row per indexed project
│   ├── symbols          # All symbols from all projects
│   ├── symbols_fts      # FTS5 virtual table for keyword search
│   ├── edges            # Call relationships (caller_id → callee_id)
│   ├── reviews          # Review history for tech debt tracking
│   └── findings         # Review findings + finding_events
├── vectors/                  # one vecq file per project and model
│   └── 3.potion-code-v2.vecq
└── models/                   # downloaded embedding model
```

To reset everything:

```bash
rm -rf ~/.codecora/cora-code/*
cora index --rebuild
```

## Schema Versioning

The database uses automatic migrations. Current schema version: **v7**.

| Version | Changes |
|---------|---------|
| v1 | Initial symbols table + FTS5 |
| v2 | Added language column |
| v3 | Added `edges` table for call graph |
| v4 | Added `embedding_tier`, `embedding_dims`, `embedding_model`, `last_embedded_at` to projects |
| v5 | Added `reviews`, `findings`, `finding_events` tables for review history and findings tracking |
| v6 | Added index config hash column for fingerprint invalidation on config changes; rebuilt FTS5 with `file` column for camelCase search |
| v7 | Added `embed_fingerprint TEXT` column to `symbols` for incremental per-symbol embedding |

## Benchmarks

`cargo bench` runs the criterion benchmarks for the index hot paths (rule engine, secret and security scan, AST/graph extraction) in `benches/scan_bench.rs`; add `-- --quick` for a short run.
