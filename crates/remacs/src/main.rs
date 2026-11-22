//! The remacs batch driver: every phase crate's primitives wired into
//! one interpreter (C: `main` in src/emacs.c running the `syms_of_*`).
//!
//! ```text
//! remacs-eval [-Q] [--batch] [-L DIR]... [-l FILE]... [--eval FORM]... [--golden FILE]
//! ```
//!
//! `-l`/`--eval` behave like `emacs --batch`: an unhandled error prints
//! its message to stderr and exits with status 255 (C: `cmd_error_internal`
//! in noninteractive mode). `--golden FILE` is the differential-test
//! driver: every form of FILE is evaluated with lexical binding and its
//! value printed with `prin1` on its own line, or `(ERR . ERROR-OBJECT)`
//! when it signals — the same protocol as `tests/golden/driver.el` run
//! by the real Emacs.

#![forbid(unsafe_code)]

use eval::Interp;
use eval::interp::{HandlerKind, Unwind};
use lisp_core::{LispObject, Qerror, Qnil, Qt};

fn main() {
    // The evaluator recurses with the Lisp program (max-lisp-eval-depth
    // 1600 by default); give it a large stack.
    let child = std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(real_main)
        .expect("spawn interpreter thread");
    let code = child.join().unwrap_or(70);
    std::process::exit(code);
}

fn real_main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut it = Interp::new();
    let mut i = 0;
    let mut code = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-Q" | "--batch" | "-batch" | "--no-site-file" | "-q" => {}
            "-L" | "--directory" => {
                i += 1;
                let dir = args.get(i).cloned().unwrap_or_default();
                let s = it.heap.make_string(&dir);
                let lp = it.heap.intern("load-path");
                let cur = it.var(lp);
                let new = it.heap.cons(s, cur);
                it.set_var(lp, new);
            }
            "-l" | "--load" => {
                i += 1;
                let file = args.get(i).cloned().unwrap_or_default();
                let f = it.heap.make_string(&file);
                if let Err(u) = top_level(&mut it, |it| it.load(f, Qnil, Qt, Qnil, Qnil)) {
                    code = report_uncaught(&mut it, u);
                    break;
                }
            }
            "--eval" | "-eval" => {
                i += 1;
                let form = args.get(i).cloned().unwrap_or_default();
                if let Err(u) = top_level(&mut it, |it| {
                    let s = it.heap.make_string(&form);
                    let r = it.read_from_string(s, Qnil, Qnil)?;
                    let obj = it.heap.car(r);
                    it.eval(obj, Qt)
                }) {
                    code = report_uncaught(&mut it, u);
                    break;
                }
            }
            "--golden" => {
                i += 1;
                let file = args.get(i).cloned().unwrap_or_default();
                code = golden(&mut it, &file);
                if code != 0 {
                    break;
                }
            }
            other => {
                eprintln!("remacs-eval: unknown argument {other}");
                code = 64;
                break;
            }
        }
        i += 1;
    }
    it.flush_out();
    code
}

/// Run F inside the batch top-level `condition-case` for `error`
/// (C: `command_loop_2 (Qerror)` + `cmd_error`).
fn top_level(
    it: &mut Interp,
    f: impl FnOnce(&mut Interp) -> eval::EvalResult,
) -> Result<LispObject, Unwind> {
    let idx = it.push_handler_pub(HandlerKind::ConditionCase { conditions: Qerror });
    let r = f(it);
    it.pop_handler_pub(idx);
    r
}

fn report_uncaught(it: &mut Interp, u: Unwind) -> i32 {
    it.flush_out();
    match u {
        Unwind::Signal { error, .. } => {
            let mut out = Vec::new();
            if it.print_error_message(error, &mut out, None).is_err() {
                out = b"peculiar error".to_vec();
            }
            out.push(b'\n');
            use std::io::Write;
            let _ = std::io::stderr().write_all(&out);
        }
        Unwind::Throw { tag, value, .. } => {
            let t = it.prin1_to_string_lossy(tag);
            let v = it.prin1_to_string_lossy(value);
            eprintln!("No catch for tag: {t}, {v}");
        }
    }
    255
}

/// The `--golden` driver (see module docs).
fn golden(it: &mut Interp, file: &str) -> i32 {
    let src = match std::fs::read_to_string(file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("remacs-eval: cannot read {file}: {e}");
            return 66;
        }
    };
    let mut pos = 0usize;
    loop {
        let next = reader::read_next_form(&mut it.heap, &src, pos);
        let form = match next {
            Ok(None) => break,
            Ok(Some((form, new_pos))) => {
                pos = new_pos;
                // C: the reader itself ran Fputhash for user-test tables;
                // ours defers that to here (still inside `read`, outside
                // the driver's condition-case).
                if let Err(u) = it.thaw_read_object(form) {
                    return report_uncaught(it, u);
                }
                form
            }
            Err(reader::ReadError::EndOfFile) => break,
            Err(e) => {
                // driver.el stops at end-of-file; other read errors are
                // uncaught there too (they happen in `read`, outside the
                // condition-case).
                let u = it.read_error_to_unwind(e);
                return report_uncaught(it, u);
            }
        };
        it.push_root(form);
        let idx = it.push_handler_pub(HandlerKind::ConditionCase { conditions: Qt });
        let r = it.eval(form, Qt);
        it.pop_handler_pub(idx);
        it.pop_root();
        match r {
            Ok(v) => {
                if let Err(u) = it.prin1(v, Qt) {
                    return report_uncaught(it, u);
                }
            }
            Err(Unwind::Signal { error, .. }) => {
                let err_sym = it.heap.intern("ERR");
                let obj = it.heap.cons(err_sym, error);
                if let Err(u) = it.prin1(obj, Qt) {
                    return report_uncaught(it, u);
                }
            }
            Err(u @ Unwind::Throw { .. }) => return report_uncaught(it, u),
        }
        it.write_out(b"\n");
    }
    0
}
