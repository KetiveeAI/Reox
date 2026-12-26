// REOX spec examples, end to end.
//
// Every program under tests/spec/ (the "Planned" examples of reox-spec.md)
// is compiled to C, built with gcc against runtime/ and run; its output is
// compared with the expected text. Programs that need no C-only runtime
// symbols are also run in the interpreter. gcc or the runtime library being
// unavailable skips the C half with a message, never a silent pass.

use std::path::{Path, PathBuf};
use std::process::Command;

use reoxc::cli::{check_file, compile_file};

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn have_gcc() -> bool {
    Command::new("gcc").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// Build librx_linux.a if it is not there yet.
fn runtime_lib() -> Option<PathBuf> {
    let runtime = crate_root().join("runtime");
    let lib = runtime.join("librx_linux.a");
    if !lib.is_file() {
        let status = Command::new("make").arg("PLATFORM=linux").current_dir(&runtime).status().ok()?;
        if !status.success() {
            return None;
        }
    }
    lib.is_file().then_some(lib)
}

fn sdl_libs() -> Vec<String> {
    Command::new("pkg-config").args(["--libs", "sdl2"]).output().ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Compile `name` to C, build it and return the program's stdout.
fn run_in_c(name: &str) -> Option<String> {
    if !have_gcc() {
        eprintln!("gcc not found, skipping the C build of {}", name);
        return None;
    }
    let lib = match runtime_lib() {
        Some(lib) => lib,
        None => {
            eprintln!("runtime library could not be built, skipping the C build of {}", name);
            return None;
        }
    };
    let source = crate_root().join("tests/spec").join(name);
    let (c_code, _) = compile_file(&source).unwrap_or_else(|(diags, sources)| panic!("{}", sources.render(&diags)));

    let out_dir = std::env::temp_dir().join(format!("reox-spec-{}-{}", std::process::id(), name.replace('.', "_")));
    std::fs::create_dir_all(&out_dir).expect("temp dir");
    let c_path = out_dir.join(format!("{}.c", name));
    let exe = out_dir.join("program");
    std::fs::write(&c_path, &c_code).expect("write C");

    let mut gcc = Command::new("gcc");
    gcc.args(["-std=gnu11", "-w", "-I"]).arg(crate_root().join("runtime"))
        .arg("-o").arg(&exe).arg(&c_path).arg(&lib).arg("-lm");
    for flag in sdl_libs() {
        gcc.arg(flag);
    }
    let build = gcc.output().expect("run gcc");
    assert!(
        build.status.success(),
        "gcc failed for {}:\n{}\n--- generated C ---\n{}",
        name, String::from_utf8_lossy(&build.stderr), c_code
    );
    let run = Command::new(&exe).output().expect("run program");
    assert!(run.status.success(), "{} exited with {}: {}", name, run.status, String::from_utf8_lossy(&run.stderr));
    Some(String::from_utf8_lossy(&run.stdout).into_owned())
}

/// Run `name` in the interpreter; `main` must return normally.
fn run_in_interpreter(name: &str) {
    let source = crate_root().join("tests/spec").join(name);
    let (ast, sources) = check_file(&source).unwrap_or_else(|(diags, sources)| panic!("{}", sources.render(&diags)));
    if let Err(e) = reoxc::interpreter::eval(&ast) {
        panic!("{}: {}", name, sources.render(&[e.into()]));
    }
}

fn every_spec_file() -> Vec<PathBuf> {
    let dir = crate_root().join("tests/spec");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).expect("tests/spec")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("rx"))
        .collect();
    files.sort();
    files
}

#[test]
fn every_spec_example_type_checks() {
    for path in every_spec_file() {
        if let Err((diags, sources)) = check_file(&path) {
            panic!("{}", sources.render(&diags));
        }
    }
}

#[test]
fn variant_result_example_runs() {
    run_in_interpreter("variant_result.rx");
    if let Some(out) = run_in_c("variant_result.rx") {
        assert_eq!(out, "42\nfailed\n3\n");
    }
}

#[test]
fn layer_button_example_builds_and_runs_against_the_runtime() {
    // button_view and friends live in the C runtime only.
    if let Some(out) = run_in_c("layer_button.rx") {
        assert!(out.ends_with("Press me\nbuilt\n"), "unexpected output: {:?}", out);
    }
}

#[test]
fn protocol_drawable_example_runs() {
    run_in_interpreter("protocol_drawable.rx");
    if let Some(out) = run_in_c("protocol_drawable.rx") {
        assert_eq!(out, "drawing circle\n3\n");
    }
}

#[test]
fn optional_values_example_runs() {
    // Zero and false are present values; only `nil` is absent.
    run_in_interpreter("optional_values.rx");
    if let Some(out) = run_in_c("optional_values.rx") {
        assert_eq!(out, "7\n0\n100\n2\n-1\n11\n-1\n1\n8\n45\n0\n2\n7\n3\n-5\n6\n");
    }
}

/// Compile `source` to C and return the first codegen or type error.
fn compile_error(name: &str, source: &str) -> String {
    let dir = std::env::temp_dir().join(format!("reox-spec-err-{}-{}", std::process::id(), name));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join(format!("{}.rx", name));
    std::fs::write(&path, source).expect("write source");
    match compile_file(&path) {
        Ok(_) => panic!("{} compiled, an error was expected", name),
        Err((diags, sources)) => sources.render(&diags),
    }
}

#[test]
fn value_optional_in_an_extern_signature_is_an_error() {
    let msg = compile_error("extern_opt", "extern fn probe(v: int?) -> int;\nfn main() { }\n");
    assert!(msg.contains("'int?' cannot be used in the signature of extern fn 'probe'"), "{}", msg);
    let msg = compile_error("extern_opt_ret", "extern fn probe() -> float?;\nfn main() { }\n");
    assert!(msg.contains("'float?' cannot be used in the signature of extern fn 'probe'"), "{}", msg);
}

#[test]
fn optional_of_a_value_struct_holding_references_is_an_error() {
    let msg = compile_error(
        "opt_refs",
        "struct Named { name: string }\nfn pick(ok: bool) -> Named? { return nil; }\nfn main() { }\n",
    );
    assert!(msg.contains("optional of 'Named' is not supported"), "{}", msg);
}

#[test]
fn value_optional_compared_with_a_value_is_an_error() {
    let msg = compile_error(
        "opt_cmp",
        "fn find() -> int? { return 1; }\nfn main() { if find() == 1 { } }\n",
    );
    assert!(msg.contains("cannot compare 'int?' and 'int'"), "{}", msg);
}

#[test]
fn numeric_casts_example_runs() {
    run_in_interpreter("numeric_casts.rx");
    if let Some(out) = run_in_c("numeric_casts.rx") {
        assert_eq!(out, "3\n-3\n35\n127\n-128\n255\n65535\n2147483647\n4000000000\n20\n-2\n300\n255\n0\n");
    }
}

/// Build `source` as a host C program and run it. Returns whether it exited
/// with success, its stdout and its stderr; None when gcc or the runtime
/// library is unavailable.
fn run_source_in_c(name: &str, source: &str) -> Option<(bool, String, String)> {
    run_source_in_c_with(name, source, None)
}

/// Like `run_source_in_c`, linking the C file `helper_c` with the program
/// (the C side of its `extern fn` declarations).
fn run_source_in_c_with(name: &str, source: &str, helper_c: Option<&str>) -> Option<(bool, String, String)> {
    if !have_gcc() {
        eprintln!("gcc not found, skipping the C build of {}", name);
        return None;
    }
    let lib = match runtime_lib() {
        Some(lib) => lib,
        None => {
            eprintln!("runtime library could not be built, skipping the C build of {}", name);
            return None;
        }
    };
    let dir = std::env::temp_dir().join(format!("reox-spec-run-{}-{}", std::process::id(), name));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let rx_path = dir.join(format!("{}.rx", name));
    std::fs::write(&rx_path, source).expect("write source");
    let (c_code, _) = compile_file(&rx_path).unwrap_or_else(|(diags, sources)| panic!("{}", sources.render(&diags)));
    let c_path = dir.join(format!("{}.c", name));
    let exe = dir.join("program");
    std::fs::write(&c_path, &c_code).expect("write C");
    let mut gcc = Command::new("gcc");
    gcc.args(["-std=gnu11", "-w", "-I"]).arg(crate_root().join("runtime"))
        .arg("-o").arg(&exe).arg(&c_path);
    if let Some(helper) = helper_c {
        let helper_path = dir.join(format!("{}_helper.c", name));
        std::fs::write(&helper_path, helper).expect("write C helper");
        gcc.arg(&helper_path);
    }
    gcc.arg(&lib).arg("-lm");
    for flag in sdl_libs() {
        gcc.arg(flag);
    }
    let build = gcc.output().expect("run gcc");
    assert!(build.status.success(), "gcc failed for {}:\n{}\n--- generated C ---\n{}",
            name, String::from_utf8_lossy(&build.stderr), c_code);
    let run = Command::new(&exe).output().expect("run program");
    Some((
        run.status.success(),
        String::from_utf8_lossy(&run.stdout).into_owned(),
        String::from_utf8_lossy(&run.stderr).into_owned(),
    ))
}

/// Run `source` in the interpreter and return the runtime error message.
fn interpreter_error(name: &str, source: &str) -> String {
    let dir = std::env::temp_dir().join(format!("reox-spec-interp-{}-{}", std::process::id(), name));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join(format!("{}.rx", name));
    std::fs::write(&path, source).expect("write source");
    let (ast, sources) = check_file(&path).unwrap_or_else(|(diags, sources)| panic!("{}", sources.render(&diags)));
    match reoxc::interpreter::eval(&ast) {
        Ok(_) => panic!("{} ran to the end, a runtime error was expected", name),
        Err(e) => sources.render(&[e.into()]),
    }
}

#[test]
fn a_cast_that_does_not_fit_stops_the_program() {
    // (name, expression of type int or float, target type). Each value is
    // just outside the target's range, or not a number at all.
    let cases: [(&str, &str, &str, &str); 9] = [
        ("int_to_u8_high", "let v: int = 256;", "v", "u8"),
        ("int_to_u8_negative", "let v: int = -1;", "v", "u8"),
        ("int_to_i8_high", "let v: int = 128;", "v", "i8"),
        ("int_to_i8_low", "let v: int = -129;", "v", "i8"),
        ("int_to_u64_negative", "let v: int = -1;", "v", "u64"),
        ("float_to_u8_high", "let v: float = 256.0;", "v", "u8"),
        ("float_to_u8_negative", "let v: float = -1.0;", "v", "u8"),
        ("float_to_int_huge", "let v: float = 10000000000000000000.0;", "v", "int"),
        ("float_nan_to_int", "let z: float = 0.0; let v: float = z / z;", "v", "int"),
    ];
    for (name, setup, value, target) in cases {
        let source = format!(
            "fn main() {{\n    println(1);\n    {}\n    let r: {} = {} as {};\n    println(2);\n}}\n",
            setup, target, value, target
        );
        let wanted = format!("cast failed: the value does not fit in '{}'", target);
        // The interpreter refuses to divide a float by zero, so the NaN
        // case exists only in the compiled program.
        if name != "float_nan_to_int" {
            let msg = interpreter_error(name, &source);
            assert!(msg.contains(&wanted), "{} in the interpreter: {}", name, msg);
        }
        if let Some((ok, out, err)) = run_source_in_c(name, &source) {
            assert!(!ok, "{} exited with success", name);
            assert_eq!(out, "1\n", "{} must stop at the cast", name);
            assert!(err.contains(&wanted), "{} stderr: {}", name, err);
        }
    }
}

#[test]
fn a_cast_between_non_numeric_types_is_an_error() {
    let msg = compile_error("cast_from_string", "fn main() { let n: int = \"12\" as int; }\n");
    assert!(msg.contains("cannot cast 'string' to 'int'"), "{}", msg);
    let msg = compile_error("cast_to_string", "fn main() { let s: string = 12 as string; }\n");
    assert!(msg.contains("cannot cast to 'string'"), "{}", msg);
    let msg = compile_error("cast_to_bool", "fn main() { let b: bool = 1 as bool; }\n");
    assert!(msg.contains("cannot cast to 'bool'"), "{}", msg);
    let msg = compile_error("cast_from_bool", "fn main() { let n: int = true as int; }\n");
    assert!(msg.contains("cannot cast 'bool' to 'int'"), "{}", msg);
}

#[test]
fn as_is_still_usable_as_a_name() {
    let dir = std::env::temp_dir().join(format!("reox-spec-as-name-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("as_name.rx");
    std::fs::write(&path, "fn main() {\n    let as: int = 4;\n    println(as + 1);\n}\n").expect("write source");
    if let Err((diags, sources)) = check_file(&path) {
        panic!("{}", sources.render(&diags));
    }
}

#[test]
fn method_syntax_example_runs() {
    run_in_interpreter("method_syntax.rx");
    if let Some(out) = run_in_c("method_syntax.rx") {
        assert_eq!(out, "3\n3\n6\n5\n3\n3\n2\n3\n2\n0\n2\nthree\n");
    }
}

#[test]
fn a_method_does_not_depend_on_a_user_function_of_the_same_name() {
    let source = "fn len(x: int) -> int { return 99; }\n\
                  fn main() {\n    let a: [int] = [1, 2];\n    println(a.len());\n    println(len(5));\n}\n";
    if let Some((ok, out, err)) = run_source_in_c("method_shadow", source) {
        assert!(ok, "{}", err);
        assert_eq!(out, "2\n99\n");
    }
}

#[test]
fn push_needs_a_mutable_place() {
    let cases = [
        ("push_let", "fn main() { let a: [int] = [1]; a.push(2); }\n",
         "cannot call 'push' on immutable variable 'a'; declare it with 'let mut'"),
        ("push_param", "fn f(a: [int]) { a.push(2); }\nfn main() { }\n",
         "cannot call 'push' on parameter 'a'"),
        ("push_temp", "fn main() { [1, 2].push(3); }\n",
         "cannot call 'push' on a temporary value of type '[int]'"),
    ];
    for (name, source, expected) in cases {
        let msg = compile_error(name, source);
        assert!(msg.contains(expected), "{}: {}", name, msg);
    }
}

#[test]
fn a_wrong_method_call_is_an_error() {
    let cases = [
        ("m_type", "fn main() { let mut a: [int] = [1]; a.push(\"x\"); }\n",
         "argument 1 type mismatch: expected 'int', found 'string'"),
        ("m_count", "fn main() { let a: [int] = [1]; println(a.len(1)); }\n",
         "expected 0 arguments, found 1"),
        ("m_unknown", "fn main() { let mut a: [int] = [1]; a.pop(); }\n",
         "'[int]' has no method 'pop'"),
        ("m_string_push", "fn main() { let mut s: string = \"x\"; s.push(\"y\"); }\n",
         "'string' has no method 'push'"),
        ("m_no_parens", "fn main() { let s: string = \"x\"; println(s.len); }\n",
         "'len' is a method of 'string'; call it with parentheses"),
        ("m_int", "fn main() { let n: int = 4; println(n.len()); }\n",
         "cannot access field 'len' on 'int'"),
        ("m_optional", "fn main() { let a: [int]? = nil; println(a.len()); }\n",
         "on optional '[int]?'"),
        ("m_untyped", "fn main() { let p = str_split(\"a,b\", \",\"); println(p.len()); }\n",
         "the type of the value before '.len' is not known"),
        ("m_void", "fn main() { let mut a: [int] = [1]; let n: int = a.push(2); }\n",
         "expected 'int', found 'void'"),
    ];
    for (name, source, expected) in cases {
        let msg = compile_error(name, source);
        assert!(msg.contains(expected), "{}: {}", name, msg);
    }
}

#[test]
fn function_types_example_runs() {
    run_in_interpreter("function_types.rx");
    if let Some(out) = run_in_c("function_types.rx") {
        assert_eq!(out, "8\n10\n4\nhi!\n42\n6\n13\nhello\nran\n40\n11\n12\n");
    }
}

/// REOX functions handed to C as callbacks, and C functions taken back as
/// values, across a real C translation unit.
#[test]
fn functions_cross_the_c_boundary_as_code_pointers() {
    let source = "\
extern fn c_each(count: int, cb: fn(int) -> int) -> int;
extern fn c_pick(which: int) -> fn(int) -> int;
extern fn c_notify(cb: fn());
extern fn c_scale(v: float, f: fn(float) -> float) -> float;
extern fn c_neg(v: int) -> int;

fn square(x: int) -> int { return x * x; }
fn half(v: float) -> float { return v / 2.0; }
fn ping() { println(\"ping\"); }

fn main() {
    println(c_each(4, square));
    println(c_each(3, action(x: int) -> int { return x + 100; }));
    let f = c_pick(1);
    println(f(7));
    println(c_pick(2)(7));
    c_notify(ping);
    c_notify(action { println(\"inline\"); });
    println(c_scale(9.0, half));
    let n = c_neg;
    println(n(5));
    println(c_each(2, c_neg));
}
";
    let helper = "\
#include <stdint.h>
int64_t c_each(int64_t count, int64_t (*cb)(int64_t)) {
    int64_t s = 0;
    for (int64_t i = 1; i <= count; i++) s += cb(i);
    return s;
}
static int64_t add1(int64_t v) { return v + 1; }
static int64_t dbl(int64_t v) { return v * 2; }
int64_t (*c_pick(int64_t which))(int64_t) { return which == 1 ? add1 : dbl; }
void c_notify(void (*cb)(void)) { cb(); }
double c_scale(double v, double (*f)(double)) { return f(v); }
int64_t c_neg(int64_t v) { return -v; }
";
    if let Some((ok, out, err)) = run_source_in_c_with("fn_c_boundary", source, Some(helper)) {
        assert!(ok, "{}", err);
        assert_eq!(out, "30\n306\n8\n14\nping\ninline\n4.5\n-5\n-3\n");
    }
}

#[test]
fn closures_example_runs() {
    run_in_interpreter("closures.rx");
    if let Some(out) = run_in_c("closures.rx") {
        assert_eq!(out, "6\n15\n5\nhello reox!\n1\n100\n109\n7\nsaved!\n12\n4\n9\nopt\n");
    }
}

#[test]
fn a_captured_reference_is_shared_and_a_weak_one_stays_weak() {
    let source = "\
ref struct Counter {
    n: int
    mut fn bump() { self.n = self.n + 1; }
}
ref struct Model {
    count: int,
    label: string
    fn reader() -> fn() -> int { return action() -> int { return count; }; }
}
fn peeker() -> fn() -> int {
    let m = Model { count: 7, label: \"m\" };
    weak let w = m;
    let peek = action() -> int {
        if let alive = w { return alive.count; }
        return -1;
    };
    println(peek());
    return peek;
}
fn main() {
    let mut c = Counter { n: 0 };
    let tick = action() { c.bump(); };
    tick();
    tick();
    println(c.n);
    let mut m = Model { count: 1, label: \"m\" };
    let read = m.reader();
    m.count = 5;
    println(read());
    println(peeker()());
}
";
    if let Some((ok, out, err)) = run_source_in_c("closure_refs", source) {
        assert!(ok, "{}", err);
        assert_eq!(out, "2\n5\n7\n-1\n");
    }
}

#[test]
fn only_a_function_that_captures_nothing_is_given_to_c() {
    let helper = "\
#include <stdint.h>
int64_t c_sum(int64_t n, int64_t (*cb)(int64_t)) { int64_t s = 0; for (int64_t i = 1; i <= n; i++) s += cb(i); return s; }
static int64_t neg(int64_t v) { return -v; }
int64_t (*c_neg(void))(int64_t) { return neg; }
";
    let source = "\
extern fn c_sum(n: int, cb: fn(int) -> int) -> int;
extern fn c_neg() -> fn(int) -> int;
fn square(x: int) -> int { return x * x; }
fn main() {
    let k: int = 10;
    // A pointer from C is a function value like any other: it can be
    // captured, stored and called.
    let neg = c_neg();
    let both = action(x: int) -> int { return neg(x) + k; };
    println(both(3));
    let fs: [fn(int) -> int] = [neg, square, both];
    println(fs[0](1) + fs[1](2) + fs[2](3));
    // Named functions, actions that capture nothing and pointers C
    // returned go to C as bare code pointers.
    println(c_sum(3, square));
    println(c_sum(3, action(x: int) -> int { return x + 1; }));
    println(c_sum(3, neg));
    let plain = action(x: int) -> int { return x * 2; };
    println(c_sum(3, plain));
}
";
    if let Some((ok, out, err)) = run_source_in_c_with("closure_c", source, Some(helper)) {
        assert!(ok, "{}", err);
        assert_eq!(out, "7\n10\n14\n9\n-6\n12\n");
    }

    let prelude = "extern fn c_sum(n: int, cb: fn(int) -> int) -> int;\nfn square(x: int) -> int { return x * x; }\n";
    let cases = [
        ("c_capturing", "fn main() { let k: int = 1; c_sum(1, action(x: int) -> int { return x + k; }); }\n",
         "this action uses 'k' from the function around it and cannot be passed to extern fn 'c_sum'"),
        ("c_variable", "fn main() { let k: int = 1; let f = action(x: int) -> int { return x + k; }; c_sum(1, f); }\n",
         "'f' may hold an action that uses variables from around it and cannot be passed to extern fn 'c_sum'"),
        ("c_parameter", "fn pass(cb: fn(int) -> int) -> int { return c_sum(1, cb); }\nfn main() { }\n",
         "'cb' may hold an action that uses variables from around it"),
        ("c_mutable", "fn main() { let mut f = square; c_sum(1, f); }\n",
         "'f' may hold an action that uses variables from around it"),
        ("c_element", "fn main() { let fs = [square]; c_sum(1, fs[0]); }\n",
         "this value may hold an action that uses variables from around it"),
    ];
    for (name, body, expected) in cases {
        let msg = compile_error(name, &format!("{}{}", prelude, body));
        assert!(msg.contains(expected), "{}: {}", name, msg);
    }
}

#[test]
fn an_action_cannot_change_its_copy_of_a_variable() {
    let cases = [
        ("cap_assign", "fn main() { let mut k: int = 1; let f = action() { k = 2; }; }\n",
         "cannot change 'k' inside an action: the action has its own copy of it"),
        ("cap_compound", "fn main() { let mut k: int = 1; let f = action() { k += 1; }; }\n",
         "cannot change 'k' inside an action"),
        ("cap_param", "fn outer(k: int) { let f = action() { k = 2; }; }\nfn main() { }\n",
         "cannot change 'k' inside an action"),
        ("cap_push", "fn main() { let mut items = [1]; let f = action() { items.push(2); }; }\n",
         "cannot change 'items' inside an action: an action can read an array or map from around it, not change it"),
        ("cap_field", "struct P { x: int }\nfn main() { let mut p = P { x: 1 }; let f = action() { p.x = 2; }; }\n",
         "cannot change 'p' inside an action"),
        ("cap_self", "struct P { x: int  mut fn grow() { let f = action() { self.x = 2; }; } }\nfn main() { }\n",
         "cannot change 'self' inside an action"),
        ("cap_nested", "fn main() { let mut k: int = 1; let f = action() { let g = action() { k = 2; }; }; }\n",
         "cannot change 'k' inside an action"),
        // A shared object follows the usual rule for its variable.
        ("cap_immutable_ref", "ref struct C { n: int  mut fn bump() { self.n = self.n + 1; } }\nfn main() { let c = C { n: 0 }; let f = action() { c.bump(); }; }\n",
         "cannot call mut method 'bump' on immutable variable 'c'"),
    ];
    for (name, source, expected) in cases {
        let msg = compile_error(name, source);
        assert!(msg.contains(expected), "{}: {}", name, msg);
        assert!(!msg.contains("<error>"), "{}: one mistake should be one error: {}", name, msg);
    }
}

#[test]
fn an_empty_array_literal_takes_its_element_type_from_its_use() {
    // An empty `[]` used to be built as an array of integers whatever its
    // declared type, so strings and objects in it were never retained.
    let source = "\
struct Pair { a: string, b: string }
ref struct Bag { items: [string] }
fn none() -> [string] { return []; }
fn count(items: [string]) -> int { return items.len(); }
fn main() {
    let mut names: [string] = [];
    let part: string = \"x\";
    names.push(part + \"y\");
    names.push(part + \"z\");
    println(names[0] + names[1]);
    let mut pairs: [Pair] = [];
    pairs.push(Pair { a: part + \"1\", b: part + \"2\" });
    println(pairs[0].a + pairs[0].b);
    let mut bag = Bag { items: [] };
    bag.items.push(part + \"!\");
    println(bag.items[0]);
    let mut empty = none();
    empty.push(part + \"?\");
    println(empty[0]);
    println(count([]));
}
";
    if let Some((ok, out, err)) = run_source_in_c("empty_array", source) {
        assert!(ok, "{}", err);
        assert_eq!(out, "xyxz\nx1x2\nx!\nx?\n0\n");
    }
}

#[test]
fn every_element_of_an_array_literal_is_checked() {
    let msg = compile_error("arr_mixed", "fn main() { let a = [1, \"two\", 3]; }\n");
    assert!(msg.contains("array element 2 type mismatch: expected 'int', found 'string'"), "{}", msg);
    let msg = compile_error("arr_undefined", "fn main() { let a = [1, missing]; }\n");
    assert!(msg.contains("undefined variable 'missing'"), "{}", msg);
}

#[test]
fn a_wrong_use_of_a_function_value_is_an_error() {
    let cases = [
        ("fn_mismatch", "fn one(x: int) -> int { return x; }\nfn main() { let f: fn(string) -> int = one; }\n",
         "expected 'fn(string) -> int', found 'fn(int) -> int'"),
        ("fn_arg", "fn one(x: int) -> int { return x; }\nfn main() { let f = one; println(f(\"a\")); }\n",
         "argument 1 type mismatch: expected 'int', found 'string'"),
        ("fn_count", "fn one(x: int) -> int { return x; }\nfn main() { let f = one; println(f(1, 2)); }\n",
         "expected 1 arguments, found 2"),
        ("fn_return", "fn main() { let f = action(x: int) -> int { return \"s\"; }; }\n",
         "return type mismatch: expected 'int', found 'string'"),
        ("fn_throws", "fn risky() throws -> int { return 1; }\nfn main() { let f = risky; }\n",
         "'risky' throws and cannot be used as a value"),
        ("fn_optional_call", "fn main() { let f: fn()? = nil; f(); }\n",
         "is not callable"),
        ("fn_optional_extern", "extern fn set_cb(cb: fn(int)?);\nfn main() { }\n",
         "optional function type '(fn(int) -> void)?' cannot be used in the signature of extern fn 'set_cb'"),
        ("fn_not_callable", "fn main() { let n: int = 3; n(1); }\n",
         "'int' is not callable"),
        ("fn_extern_string", "extern fn set_cb(cb: fn(string));\nfn main() { }\n",
         "function type 'fn(string) -> void' cannot be used in the signature of extern fn 'set_cb'"),
        ("fn_extern_value", "extern fn c_name(id: int) -> string;\nfn main() { let f = c_name; }\n",
         "extern fn 'c_name' cannot be used as a value"),
        ("fn_dup_param", "fn main() { let f = action(x: int, x: int) { }; }\n",
         "'x' already defined"),
    ];
    for (name, source, expected) in cases {
        let msg = compile_error(name, source);
        assert!(msg.contains(expected), "{}: {}", name, msg);
    }
}

#[test]
fn optional_functions_example_runs() {
    run_in_interpreter("optional_functions.rx");
    if let Some(out) = run_in_c("optional_functions.rx") {
        assert_eq!(out, "11 -1 8 -1\nfalse true\n-1\n4\n17\n-1\n14\n16\n");
    }
}

/// Signals, field defaults and `@Bind` change counting. The interpreter
/// has no `rx_bind_*` functions, so this example runs as C only.
#[test]
fn layer_signals_example_runs() {
    if let Some(out) = run_in_c("layer_signals.rx") {
        assert_eq!(
            out,
            "count 5 3 0\n8\nchanged 11\nchanged 14\ncleared\ntotal 0 1\n7\ntrue false\nfalse\ntrue\n"
        );
    }
}

/// A panel with a title and a size gets `run`, which calls the UI
/// module's `ui_run_panel` with an action that builds the view.
#[test]
fn panel_example_runs() {
    if let Some(out) = run_in_c("panel.rx") {
        assert_eq!(out, "Counter 240x160 n=7\nn=9\n");
    }
}

#[test]
fn a_panel_without_a_ui_module_is_an_error() {
    let source = "panel Main { title: \"T\", size: (1, 2), fn root() -> int { return 1; } }\nfn main() { Main.run(); }\n";
    let errors = compile_error("panel_no_module", source);
    assert!(errors.contains("undefined variable 'ui_run_panel'"), "{}", errors);
    assert!(errors.contains("import nxui"), "{}", errors);
}

#[test]
fn signals_and_defaults_work_in_the_interpreter() {
    let source = "\
layer Counter {
    @Bind let n: int = 5;
    let label: string = \"count\";
    let off: bool;
    signal changed: int;
    signal cleared;
    mut fn bump() { self.n = self.n + 1; emit changed(self.n); emit cleared; }
}
fn main() {
    let mut c = Counter {};
    c.bump();
    c.changed = action(v: int) { println(\"changed \" + str(v)); };
    c.bump();
    println(c.label + \" \" + str(c.n) + \" \" + str(c.off));
}
";
    let dir = std::env::temp_dir().join(format!("reox-spec-{}-signals_interp", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("signals.rx");
    std::fs::write(&path, source).expect("write source");
    let out = Command::new(env!("CARGO_BIN_EXE_reoxc")).arg(&path).arg("--run").output().expect("run reoxc");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "changed 7\ncount 7 false\n");
}

#[test]
fn a_wrong_use_of_a_layer_feature_is_an_error() {
    let cases = [
        ("emit_outside", "fn main() { emit done; }\n", "'emit' is only allowed inside a layer"),
        ("emit_unknown", "layer L { signal a; fn f() { emit b; } }\nfn main() { }\n", "layer 'L' has no signal 'b'"),
        ("emit_payload", "layer L { signal a: int; fn f() { emit a(\"x\"); } }\nfn main() { }\n",
         "argument 1 type mismatch: expected 'int', found 'string'"),
        ("emit_missing_payload", "layer L { signal a: int; fn f() { emit a; } }\nfn main() { }\n",
         "expected 1 arguments, found 0"),
        ("signal_handler_type", "layer L { signal a: int; }\nfn main() { let mut l = L {}; l.a = action(s: string) { }; }\n",
         "cannot assign"),
        ("default_not_constant", "fn one() -> int { return 1; }\nlayer L { let n: int = one(); }\nfn main() { }\n",
         "the default of field 'n' must be a literal constant"),
        ("default_type", "layer L { let n: int = \"x\"; }\nfn main() { }\n",
         "the default of field 'n' is 'string', but the field is 'int'"),
        ("mut_body", "layer L { @Bind let n: int = 0; mut fn body() -> int { self.n = 1; return 0; } }\nfn main() { }\n",
         "'body' of layer 'L' cannot be a 'mut fn'"),
        ("body_writes", "layer L { @Bind let n: int = 0; fn body() -> int { self.n = 1; return 0; } }\nfn main() { }\n",
         "cannot assign through 'self' in method 'body' of 'L'"),
        ("bind_unknown", "layer L { @State let n: int = 0; }\nfn main() { }\n", "expected 'Bind' after '@'"),
    ];
    for (name, source, expected) in cases {
        let msg = compile_error(name, source);
        assert!(msg.contains(expected), "{}: {}", name, msg);
    }
}

/// A value struct is the action's own copy, so the rule for layers and
/// `ref struct`s (an action may change them from any method) does not
/// reach it.
#[test]
fn an_action_in_a_method_may_change_only_a_shared_object() {
    let msg = compile_error("value_self", "struct P { x: int fn f() -> fn() { return action() { self.x = 1; }; } }\nfn main() { }\n");
    assert!(msg.contains("cannot change 'self' inside an action"), "{}", msg);
    let source = "\
ref struct Model {
    count: int
    fn adder() -> fn() { return action() { self.count = self.count + 1; }; }
}
fn main() {
    let m = Model { count: 1 };
    let add = m.adder();
    add();
    add();
    println(str(m.count));
}
";
    if let Some((ok, out, err)) = run_source_in_c("shared_self_action", source) {
        assert!(ok, "{}", err);
        assert_eq!(out, "3\n");
    }
}

/// An action is generated as a function of its own. It must count `@Bind`
/// writes and fill in layer field defaults exactly like the code around it.
#[test]
fn bind_writes_and_field_defaults_work_inside_an_action() {
    let source = "\
extern fn rx_bind_change_count() -> int;
layer Counter {
    @Bind let n: int = 5;
    let step: int = 2;
    fn adder() -> fn() { return action() { self.n = self.n + self.step; }; }
}
fn main() {
    let mut c = Counter {};
    let add = c.adder();
    add();
    add();
    let outside = action() { c.n += 1; };
    outside();
    println(str(c.n) + \" \" + str(rx_bind_change_count()));
    let make = action() -> Counter { return Counter {}; };
    let made = make();
    println(str(made.n) + \" \" + str(made.step));
}
";
    if let Some((ok, out, err)) = run_source_in_c("bind_in_action", source) {
        assert!(ok, "{}", err);
        assert_eq!(out, "10 3\n5 2\n");
    }
}

#[test]
fn spec_example_sources_are_in_the_corpus_directory() {
    assert!(Path::new(&crate_root().join("tests/spec/shapes.rx")).is_file());
}
