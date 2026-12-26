# Reox Language Specification v1.0

## Goals

- Simpler than C++, safer than C
- Built for NeolyxOS
- AI-native syntax
- Fast compilation
- Easy to learn

## Implementation Status

| Feature                           | Parser          | TypeCheck | Codegen | Interpreter |
| --------------------------------- | --------------- | --------- | ------- | ----------- |
| Functions (`fn`)                  | Done            | Done      | Done    | Done        |
| Structs (`struct`)                | Done            | Done      | Done    | Done        |
| Imports (`import a.b.c;`)         | Done            | Done      | Done    | Done        |
| Extern (`extern fn`)              | Done            | Done      | Done    | Done        |
| Variables (`let`/`mut`)           | Done            | Done      | Done    | Done        |
| Control flow (`if`/`while`/`for`) | Done            | Done      | Done    | Done        |
| Match expressions                 | Done            | Done      | Done    | Done        |
| Guard/Defer                       | Done            | Done      | Done    | Done        |
| Try/Catch/Throw (typed errors)    | Done            | Done      | Done    | Partial     |
| ARC (`ref struct`, `weak`)        | Done            | Done      | Done    | -           |
| Async/Await                       | Done            | Done      | Done    | Done        |
| Trailing closures                 | Done            | -         | Done    | Done        |
| Optional chaining (`?.`)          | Done            | -         | Done    | Done        |
| Null coalescing (`??`)            | Done            | -         | Done    | Done        |
| Compound assign (`+=`)            | Done            | Done      | Done    | Done        |
| Increment/Decrement               | Done            | Done      | Done    | Done        |
| Bitwise operators                 | Done            | Done      | Done    | Done        |
| Range expressions (`..`)          | Done            | -         | Done    | Done        |
| `variant` (tagged union)          | Done            | Done      | Done    | Done        |
| Match on variant payloads         | Done            | Done      | Done    | Done        |
| Match exhaustiveness check        | -               | Done      | -       | -           |
| Methods and `self` (`mut fn`)     | Done            | Done      | Done    | Done        |
| Generics (monomorphised)          | Done            | Done      | Done    | Done        |
| `protocol` (static dispatch)      | Done            | Done      | Done    | Done        |
| `extension` (type ext)            | Done            | Done      | Done    | Done        |
| `layer` (UI component)            | Done            | Done      | Done    | Done        |
| `panel` (window)                  | Done            | Done      | Done    | Done        |
| `@Bind` (change tracking)         | Done            | Done      | Done    | As `let`    |
| `signal`/`emit`                   | Done            | Done      | Done    | Partial     |
| `const`/`static`                  | Done            | Done      | Done    | Done        |
| `typealias`                       | Done            | Done      | Done    | Done        |
| `pub` visibility (across files)   | Done            | Done      | -       | -           |
| Gesture handlers                  | Done            | -         | Done    | -           |

Rows marked `-` have nothing to do at that stage. Every row above is covered
by tests under `reox-lang/src` and `reox-lang/tests`; the three examples
below marked with a test file are compiled to C, built against `runtime/`
with gcc and run by `reox-lang/tests/spec_examples.rs`.

## Syntax Reference

### Hello World

```reox
fn main() {
    print("Hello from Reox!");
}
```

### Variables & Types

```reox
let x: int = 42;              // Immutable by default
let mut y: int = 10;          // Mutable with 'mut'
let name: string = "NeolyxOS";
let active: bool = true;
```

### Functions

```reox
fn add(a: int, b: int) -> int {
    return a + b;
}

// Short form
fn multiply(a: int, b: int) -> int = a * b;
```

### Structures

```reox
struct User {
    id: int,
    name: string,
    email: string
}

let user = User {
    id: 1,
    name: "Swana",
    email: "swana@neolyx.os"
};
```

### Pattern Matching

```reox
match command {
    "save" => save_file(),
    "load" => load_file(),
    "exit" => return,
    _ => print("Unknown command")
}
```

### Variant Types

Test: `reox-lang/tests/spec/variant_result.rx`.

```reox
variant Direction {
    Up,
    Down,
    Left,
    Right
}

variant Result {
    Ok(value: int),
    Err(message: string)
}

fn describe(result: Result) {
    match result {
        Ok(v) => print_int(v),
        Err(msg) => println(msg)
    }
}
```

A `match` must be exhaustive: the compiler lists the missing cases
(`missing: Some(Err(_)), Nothing`). Patterns nest (`Some(Ok(v))`), may be
qualified (`Result.Ok(v)`), and `_` or a binding catches the rest. Cases are
constructed as `Ok(42)`, `Result.Ok(42)` or the legacy `Result_Ok(42)`;
payloads may be positional (`Some(T)`) or named (`Err(message: string)`).

### Methods and `self`

```reox
struct Counter {
    count: int

    fn value() -> int { return count; }       // implicit self.count
    mut fn bump(by: int) { self.count += by; } // mutation needs `mut fn`
    static fn make() -> Counter { return Counter { count: 0 }; }
}

extension Counter {
    mut fn twice() { self.bump(1); self.bump(1); }
}

let mut c = Counter.make();   // a mut method needs a `let mut` receiver
c.twice();
```

Methods declared inside `struct`, `extension`, `layer` and `panel` bodies
take an implicit `self`; `obj.method(args)` dispatches statically and
compiles to `TypeName_method(TypeName* self, ...)`.

### Methods on arrays, strings and maps

Arrays, strings and maps have a few methods the compiler knows. Each one is
an existing free function written with the value first; it does nothing the
free function does not, and the free function keeps working.

| Method | On | Same as | Result |
|---|---|---|---|
| `a.len()` | array `[T]` | `len(a)` | `int`, the number of elements |
| `a.push(x)` | array `[T]` | `push(a, x)` | nothing; `x` must be a `T` |
| `s.len()` | `string` | `len(s)` | `int` |
| `m.len()` | map `[string: V]` | `len(m)` | `int`, the number of keys |

```reox
let mut names: [string] = ["tea"];
names.push("milk");
if names.len() > 1 { println(names[1]); }
```

- **`push` needs a mutable place**, the same rule as `a[i] = x`: a
  `let mut` variable, or a field or element reached through one
  (`basket.items.push(x)`, `grid[1].push(x)`). On a `let` variable, a
  parameter or a temporary it is a compile error.
- **The receiver's type must be known.** A runtime function's result has no
  static type, so give the variable one first:
  `let parts: [string] = str_split(s, ",");` then `parts.len()`.
- **Optionals have no methods.** Unwrap an `[int]?` with `if let` or `??`
  before calling `len`.
- Any other name is a compile error that lists the methods:
  `'[int]' has no method 'pop'`.
- A method does not depend on what the program itself calls `len` or
  `push`; `a.len()` is always the runtime's length.

Example: `reox-lang/tests/spec/method_syntax.rx`.

### Function types

A function is a value. Its type is written `fn(int, string) -> bool`;
without `->` the function returns nothing: `fn()`.

```reox
fn twice(x: int) -> int { return x * 2; }
fn apply(f: fn(int) -> int, v: int) -> int { return f(v); }

let f = twice;                                   // a named function
let g = action(x: int) -> int { return x + 1; }; // written in place
let n = apply(f, 5) + apply(g, 5);

struct Button { label: string, on_click: fn() }
let b = Button { label: "OK", on_click: action { println("clicked"); } };
b.on_click();
```

- **Two ways to make one**: the name of a function, or an `action`.
  `action(params) -> Type { body }`; `action { body }` takes no parameters
  and returns nothing.
- **A function value can go anywhere a value can**: a variable, a parameter,
  a result, a struct field, an array element. Call it with `(...)`.
- **The types must match exactly.** `fn(int) -> int` does not accept a
  `fn(i32) -> int`; there is no conversion between function types.
- **An optional function is a function or `nil`**: `fn(int)?`. Use it like
  any optional (`if let`, `??`, `== nil`); it cannot be called before it is
  unwrapped. When the function returns something, put the function type in
  parentheses: `(fn(int) -> int)?` is an optional function, while
  `fn(int) -> int?` is a function that returns an optional. An optional
  function cannot be used in the signature of an `extern fn`.
- **Not supported yet**: a `throws` function as a value, a generic function
  as a value, and a method as a value. Each is a compile error.

Examples: `reox-lang/tests/spec/function_types.rx`,
`reox-lang/tests/spec/optional_functions.rx`.

### Actions that capture

An action may use the variables of the function around it, and `self`. It
takes them **when it is created**, and keeps them for as long as the action
itself is held.

```reox
fn make_adder(k: int) -> fn(int) -> int {
    return action(x: int) -> int { return x + k; };   // keeps its own k
}

let add5 = make_adder(5);
let n = add5(1);                                      // 6
```

- **A value is the action's own copy.** Numbers, `bool`, structs and
  variants are copied. A change made to the variable afterwards is not seen
  by the action, and the action cannot change its copy: `cannot change 'k'
  inside an action: the action has its own copy of it`.
- **A `ref struct` or layer is shared.** The action holds a reference to the
  same object, so both sides see every change. Keep state that an action
  changes in a `ref struct`:

  ```reox
  ref struct Counter { n: int  mut fn bump() { self.n = self.n + 1; } }

  let mut c = Counter { n: 0 };
  let tick = action() { c.bump(); };
  tick();                                             // c.n is 1
  ```

  Inside a method of a `ref struct` or layer, an action may change `self`
  even when the method is not a `mut fn`: the object is shared, and the
  action runs after the method has returned.

- **A string, array or map is shared and read-only.** The action holds a
  reference to it and can read it. Changing a captured array or map from
  inside an action (`items.push(x)`, `items[0] = x`) is a compile error for
  now; put the array in a `ref struct` and change it through that.
- **`self` can be used** inside an action written in a method, as `self.x`
  or by the bare field name. The same two rules apply to it.
- **A `weak` variable stays weak.** An action holds every other reference
  strongly, so an object that stores an action which uses that object keeps
  itself alive for ever. Break the cycle with a weak variable:

  ```reox
  ref struct Panel {
      title: string,
      handlers: [fn() -> string]

      mut fn install() {
          weak let me = self;
          self.handlers.push(action() -> string {
              if let p = me { return p.title; }
              return "gone";
          });
      }
  }
  ```

- **Actions nest.** An action inside an action may use a variable of the
  outermost function; both actions take it.

In the generated C a function value is a pointer to a small reference
counted object (`rx_fn`). A named function, and an action that uses nothing
from around it, is a static object: nothing is allocated and nothing is
counted. An action that captures is allocated where it is written, holds the
captured values, and is freed, releasing them, when its last holder lets go.

**Functions and C.** A function type can appear in an `extern fn`
signature, in both directions, so REOX code can hand C a callback and take
one back:

```reox
extern fn c_each(count: int, cb: fn(int) -> int) -> int;

let sum = c_each(4, action(x: int) -> int { return x * x; });
```

- C calls the function with C types, so a function type in an `extern fn`
  signature may only take and return numbers and `bool` (or return
  nothing). A string, array, struct or another function type there is a
  compile error. The same rule decides whether an `extern fn` itself can be
  used as a value.
- C receives a bare code address, which has no room for captured values. So
  the function given to an `extern fn` must be one the compiler can see
  captures nothing: a named function, an action that uses nothing from
  around it, a function C returned, or a `let` (not `let mut`) variable set
  directly to one of those. Anything else — an action that captures, a
  parameter, a field, an array element — is a compile error:
  `'cb' may hold an action that uses variables from around it and cannot be
  passed to extern fn 'c_each'`.
- A function pointer returned by C becomes an ordinary function value. A
  null pointer returned where the signature says `fn(...)` stops the program.

Examples: `reox-lang/tests/spec/closures.rx`, `reox-lang/tests/arc/closures.rx`.


### Generics

```reox
fn swap<T>(a: T, b: T) -> T { return b; }
struct Box<T> { value: T  fn get() -> T { return self.value; } }
variant Option<T> { Some(T), None }          // in the prelude
variant Result<T, E> { Ok(T), Err(E) }       // in the prelude

let b = Box { value: 41 };                   // Box<int>, mangled Box__int
let o: Option<int> = None;                   // type arguments from context
fn show<T: Drawable>(x: T) { x.draw(); }     // bounds are protocols
```

Generic declarations are instantiated per concrete type set at their use
sites (monomorphisation); type arguments are inferred from the arguments
and from the expected type.

### Layer — UI Component

A layer is a shared object (like a `ref struct`) that holds the state of one
part of the user interface.

Tests: `reox-lang/tests/spec/layer_signals.rx` and
`reox-lang/tests/spec/layer_button.rx` (the second links against the
runtime's `button_view`, `button_set_style` and theme colors from
`import prelude;`).

```reox
layer Counter {
    @Bind let n: int = 5;          // a write is counted as a change
    let step: int = 2;             // default: used when a literal leaves it out
    let taps: int;                 // no default: zero

    signal changed: int;           // a handler the owner sets, with a payload
    signal cleared;                // a handler without a payload

    mut fn bump() {
        self.n = self.n + self.step;
        emit changed(self.n);
    }
}

let mut c = Counter { step: 3 };   // n is 5
c.changed = action(v: int) { println(str(v)); };
c.bump();                          // prints 8
```

- **Field defaults.** `let name: T = constant;` gives the value a layer
  literal uses when it leaves the field out. The constant is a number, a
  string, `true`, `false` or `nil`. A field without a default is zero
  (`0`, `false`, `nil`).
- **Signals.** `signal name: T;` declares a field of type `fn(T)?`
  (`signal name;` gives `fn()?`). Whoever holds the layer sets it:
  `layer.name = action(v: T) { ... };`, or `nil` to remove the handler.
  `emit name(value);` calls the handler when one is set and does nothing
  otherwise. `emit` is only allowed inside the layer that declares the
  signal.
- **`@Bind` fields.** Every write to a `@Bind` field (`=`, `+=`, `++`, from
  inside or outside the layer) first calls `rx_bind_changed()` in the
  runtime. A user interface library calls `rx_bind_take_changed()` after an
  event handler has returned, and builds the interface again when it
  answers true. Writes to other fields are not counted.
- **`body`.** A layer with `@Bind` fields cannot declare `mut fn body`:
  `body` describes the interface from the state and runs again after every
  change, so it must not change the layer. Actions created in `body` may
  (see "Actions that capture").
- **Interpreter.** Defaults and signals work in the interpreter. It keeps
  no change count, and it still copies a layer where compiled code shares
  it, so a change made by an action is only seen in compiled code.

### Panel — Window

Test: `reox-lang/tests/spec/panel.rx`.

A panel is a layer that also names a window. Everything a layer has (fields,
`@Bind`, signals, methods) works in a panel the same way.

```reox
import nxui;

panel Main {
    title: "Counter",
    size: (240, 160),

    @Bind let n: int = 0;

    fn root() -> View {
        return ui_vstack(8, [
            ui_label(str(self.n)),
            ui_button("+", action() { self.n = self.n + 1; })
        ]);
    }
}

fn main() -> int {
    return Main.run();
}
```

- **`title`** is a string and **`size`** is `(width, height)` in pixels. Both
  are ordinary expressions. They are properties of the panel, not fields: in
  a panel `name: value` is a property, and a field is written
  `let name: Type;`. Any other property name is a compile error.
- **`fn root() -> View`** describes what the window shows. It takes no
  parameters and is not `static`, `mut fn`, `async` or `throws`.
- **`Name.run()`** is generated: `static fn run() -> int`. It creates one
  panel and calls
  `ui_run_panel(title, width, height, action() -> View { return panel.root(); })`.
  The compiler knows nothing else about windows. `ui_run_panel` comes from
  the UI module in scope (on NeolyxOS, `import nxui;`); it opens the window,
  calls the action whenever the view must be built, and returns when the
  window closes. Without such a module `run` does not compile:
  `undefined variable 'ui_run_panel'`.
- `root` returns whatever type the module's `ui_run_panel` takes; a mismatch
  is an ordinary type error.
- A panel must not define `run` itself.
- **A panel with neither `title` nor `size`** is a layer and nothing more: it
  gets no `run`. Giving only one of the two is a compile error.

### Protocol — Interface

Test: `reox-lang/tests/spec/protocol_drawable.rx`.

```reox
protocol Drawable {
    fn draw(canvas: View);
    fn bounds() -> Rect;
}

struct Circle { radius: float }

extension Circle : Drawable {
    fn draw(canvas: View) {
        println("drawing circle");
    }
    fn bounds() -> Rect {
        return rect(0.0, 0.0, self.radius * 2.0, self.radius * 2.0);
    }
}

fn render<T: Drawable>(item: T, canvas: View) {
    item.draw(canvas);      // static dispatch, no vtable
}
```

`extension Type : Protocol` must implement every protocol method with the
same signature; missing or mismatched methods are listed in one diagnostic.
Protocols are not types: they are used as generic bounds.

### Modules

```reox
import geometry;        // geometry.rx next to the entry file, or in stdlib/
import util.math;       // util/math.rx

let r = rect(0.0, 0.0, 2.0, 3.0);   // pub items are available unqualified
let a = geometry.area(r);           // or qualified by module name
```

Every file is a module named after its stem. `pub` controls what other
files may use; using a private item, or an item of a module the file does
not import, is a diagnostic with a hint. Import cycles are reported.

An import is searched for next to the importing file, next to the entry
file, in each directory given with `reoxc -I <dir>` (or listed in
`REOX_IMPORT_PATH`, separated like `PATH`), and last in the standard library.
An SDK ships its own modules in such a directory.

### AI Integration

```reox
// Uses built-in ai.generate() function
fn main() {
    let response = ai_generate("gemini-2.0-flash", "Explain REOX language");
    print(response);
}
```

## Memory Model: Automatic Reference Counting

REOX manages memory with automatic reference counting (ARC), the same model
Swift uses. There is no garbage collector, no collection pauses and no borrow
checker. The compiler inserts every retain and release; the programmer only
has to know which values are references and how to avoid reference cycles.

### Value types and reference types

| Kind | Types | Stored | Copied on assignment |
|---|---|---|---|
| Value | `int`, `float`, `bool`, fixed-width integers, `struct`, `variant` | inline (C struct by value) | yes, field by field |
| Reference | `string`, arrays `[T]`, maps `[string: V]`, `ref struct`, `layer`, `Error` | on the heap, behind a pointer | no, the reference is shared |

A `ref struct` is declared like a struct and used like one, but every instance
lives on the heap and is shared by reference:

```reox
ref struct Node {
    value: int,
    next: Node?,          // strong reference, optional
    weak parent: Node     // weak reference, reads as Node?
}

let a = Node { value: 1 };
let b = a;                // b and a are the same object
```

A plain `struct` may hold reference-typed fields; copying the struct retains
each such field and releasing the struct releases them.

### What the compiler guarantees

- Every reference is released exactly when its last owner goes away: at the
  end of the scope that declared a binding, on reassignment, when the struct
  or array or map holding it is freed, and when a temporary's statement ends.
- Releases happen on every exit path: fall-through, `return`, `break`,
  `continue`, `throw` and a failed `try`.
- `defer` blocks run before the function's locals are released, in reverse
  order of declaration, on every exit path.
- Returning a reference transfers ownership to the caller; passing one as an
  argument lends it for the duration of the call.
- Deallocation is synchronous and deterministic: an object is freed at the
  moment its count reaches zero, so the order of frees is the same on every
  run.
- Overflowing a reference count or releasing a freed object aborts the
  program instead of corrupting memory.

### Cycles and `weak`

ARC does not collect cycles. Two objects that hold strong references to each
other keep each other alive forever:

```reox
let mut a = Node { value: 1, next: nil };
let b = Node { value: 2, next: a };
a.next = b;               // a -> b -> a: neither is ever freed
```

Break every cycle with a `weak` reference on the "back" edge. A weak slot does
not keep its target alive and reads as an optional (`T?`) that becomes `nil`
once the target is gone:

```reox
ref struct Parent { name: string, child: Child? }
ref struct Child { weak parent: Parent }

let mut p = Parent { name: "root", child: nil };
let c = Child { parent: p };
p.child = c;              // c -> p is weak, so this is not a cycle

if let owner = c.parent { println(owner.name); } else { println("gone"); }
```

`weak` is allowed on fields of a `ref struct` and on local bindings
(`weak let w = node;`), and only for reference types. Use `if let`, `?.` or
`??` to read a weak or optional reference; accessing a field through `T?`
directly is a type error.

### Numeric casts

`value as Type` converts between numeric types: `int`, `float`, `i8`, `i16`,
`i32`, `i64`, `u8`, `u16`, `u32`, `u64` and `usize`. Nothing else can be
cast: not `bool`, not `string`, not structs. That is a compile error.

```reox
let ratio: float = done as float / total as float;
let percent: int = (ratio * 100.0) as int;
let level: u8 = percent as u8;
```

- **Float to integer** drops the fraction, toward zero: `3.99 as int` is `3`,
  `-3.99 as int` is `-3`.
- **Integer to float** never fails. An integer too large to be exact in a
  float becomes the nearest float.
- **A value that does not fit the target stops the program** with the logged
  message `cast failed: the value does not fit in 'u8'`. This covers
  integers outside the target's range, floats outside it, and NaN and
  infinities. Nothing is clamped and nothing wraps around.
- **Precedence**: `as` binds tighter than `*` and `/` and looser than the
  prefix operators. `-x as int * 2` is `((-x) as int) * 2`. Casts chain left
  to right: `x as int as u16`.
- `as` is not a reserved word. It can still be used as a name.

In the generated C a cast that can lose the value calls a checked helper
from `reox_runtime.h` (`rx_cast_s_u` and friends); a cast that cannot (a
widening one, or any cast to `float`) is a plain C conversion.

### Optionals of plain values

`int?`, `float?`, `bool?`, the sized integers and value structs can be
optional too. Zero and `false` are present values; only `nil` is absent.

```reox
fn find(a: int) -> int? {
    if a >= 0 { return a; }
    return nil;
}

let n = find(0) ?? 100;          // 0: zero is present
if let v = find(2) { println(v); }
if find(-1) == nil { println("absent"); }
```

- A plain value is accepted where its optional is expected (return,
  assignment, argument); read it back with `if let` or `??`.
- An optional can be compared only with `nil`.
- A plain field read through `?.` (`node?.count`) is an optional of the
  field's type.
- A value optional cannot appear in an `extern fn` signature: C has no
  matching type.
- `S?` is refused when `S` is a value struct that holds references
  (a `string` field, for example); use a `ref struct`.

In the generated C a value optional is `struct { bool has; T value; }`
(`rx_opt_int`, `rx_opt_Point`, ...). Optional references stay nullable
pointers. Example: `reox-lang/tests/spec/optional_values.rx`.

### Mutability

A binding declared with `let` cannot be reassigned, and nothing can be mutated
through it, reference types included: `let n = Node { value: 1 }; n.value = 2;`
is an error. Declare the binding `let mut` to mutate the object it refers to.

### Strings at the C boundary

Inside REOX a `string` is a reference counted object. In an `extern fn`
signature, `string` parameters and results are plain C strings (`const char*`):
arguments are passed as borrowed C strings for the duration of the call, and a
returned C string is copied into a new REOX string. Other reference types cross
`extern` unchanged, and an `extern fn` that returns one must return a +1
reference.

## Error Model: Typed Errors

Errors are ordinary values of types that conform to the intrinsic `Error`
protocol (declared in the prelude as `protocol Error {}`). An error type must be
a `ref struct`:

```reox
ref struct ParseError { code: int, text: string }
extension ParseError: Error { }
```

A function that can fail is marked `throws`; it returns either its value or an
error. Call it with `try`, which propagates the error to the caller when the
call fails:

```reox
fn parse(n: int) throws -> int {
    if n < 0 { throw ParseError { code: 42, text: "negative" }; }
    return n;
}

fn forward(n: int) throws -> int {
    let v = try parse(n);     // on error: locals released, error returned
    return v * 2;
}
```

Rules:

- `throw` is allowed in a function declared `throws` or inside a `try { }`
  block. The thrown value must conform to `Error`.
- A call to a `throws` function must be marked `try`; `try` on a call that
  cannot throw is an error.
- `try` on its own is only allowed in a `throws` function or inside a
  `try { } catch` block.
- `main` cannot be declared `throws`; catch errors inside it.
- `catch e` binds the error as `Error`; `catch e as ParseError` binds it as
  that type and lets any other error continue to the next enclosing handler
  (or to the caller of a `throws` function).

```reox
try {
    try {
        let v = try forward(-1);
        println(v);
    } catch e as ParseError {
        println("parse failed: " + str(e.code));
    }
} catch e {
    println("some other error");     // anything ParseError did not catch
}
```

A `try` statement has exactly one `catch` clause; nest `try` blocks to handle
several error types.

`fn f() throws -> T` is sugar for returning `Result<T, Error>`: the generated C
function returns a `Result__T__Error` struct holding either the value or the
error object. No `setjmp`/`longjmp` is involved, so every path is a normal
return and ARC releases apply as usual. The error object is owned by whoever
catches it and is released when the catch block ends.

## Compilation Pipeline

```
.rx source file
     |
Lexer (tokenize)
     |
Parser (build AST)
     |
Type Checker (validate)
     |
C Code Generator
     |
C Compiler + REOX Runtime
     |
Native Executable (ELF)
```

## File Extensions

- `.rx` — REOX source files
- `.reox` — REOX source files (legacy, both supported)

## C Runtime

The REOX runtime is a C library providing:

- UI widget rendering (via SDL backend)
- Animation system with easing functions
- Theme/color management
- State management with diffing
- Transition system
- FFI bridge for C/C++ interop
- Accessibility support
- Desktop integration

Build: `cd runtime && make`

## Package Manager

```bash
reoxc pkg init               # Initialize project
reoxc pkg add <name>          # Add dependency
reoxc pkg remove <name>       # Remove dependency
reoxc pkg install             # Install all deps
reoxc pkg list                # List installed packages
```

## Contributing

See `todo.md` for full project status, contribution areas, and build instructions.
