# Code rules


- No `unsafe`. No `unwrap`/`expect`/`panic!` outside tests; return `Result`. Errors are plain enums with hand-written `Display` and `From` impls; `main.rs` returns `Result<(), Box<dyn Error>>`.
- No `println!`/`eprintln!` outside `cmd.rs` files and `main.rs`. **`lazytrack event` prints nothing on stdout in any code path** (Claude Code feeds hook stdout to the model) and always exits 0.
- Never read the wall clock inside `logic.rs`; pass time in.
- SQL uses bound parameters only. Schema changes are a new file in `migrations/`, never an edit to an old one.
- Never log or print window titles, session titles, URLs or prompt text. Diagnostics use counts and ids.
- Test fixtures are synthetic. Never copy data from a real `lazytrack.db`, spool file or Claude transcript into the repo.

