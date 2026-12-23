// REOX Compiler - Type Checker
// Validates types and builds symbol table
// Zero external dependencies

#![allow(dead_code, unused_imports, unused_variables)]

mod lower;
mod types;

pub use types::*;

use std::collections::{HashMap, HashSet};

use crate::parser::{
    Ast, Decl, Stmt, Expr, Literal, BinOp, UnaryOp,
    FnDecl, StructDecl, ExternDecl, Block, Type, LetStmt,
    ReturnStmt, IfStmt, WhileStmt, ForStmt, GuardStmt, DeferStmt,
    TryCatchStmt, ThrowStmt, CompoundOp,
    VariantDecl, ProtocolDecl, ExtensionDecl, LayerDecl, PanelDecl, ConstDecl, TypeParam, Field,
    builtin_method, builtin_method_names, BUILTIN_ARRAY, BUILTIN_MAP, BUILTIN_METHODS, BUILTIN_STRING,
};
use crate::lexer::Span;
use crate::modules::ModuleMap;
use lower::{Lowerer, Resolution, Resolutions, SiteKey, SiteKind};

/// Type check error, located by a source span
#[derive(Debug, Clone, PartialEq)]
pub struct TypeError {
    pub message: String,
    pub span: Span,
    /// Optional suggestion on how to fix the error.
    pub hint: Option<String>,
}

impl TypeError {
    pub fn new(message: impl Into<String>, span: &Span) -> Self {
        Self {
            message: message.into(),
            span: *span,
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn line(&self) -> u32 {
        self.span.line
    }

    pub fn column(&self) -> u32 {
        self.span.column
    }

    pub fn display(&self) -> String {
        format!("type error[{}:{}]: {}", self.span.line, self.span.column, self.message)
    }
}

impl std::fmt::Display for TypeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.display())
    }
}

impl std::error::Error for TypeError {}

/// Deepest expression tree the checker walks before reporting an error
/// instead of recursing further.
pub const MAX_EXPR_DEPTH: usize = 1024;

/// Longest chain of type aliases followed before reporting a cycle.
const MAX_ALIAS_CHAIN: usize = 64;

/// Stack reserved for type checking; see `check`.
const CHECK_STACK_BYTES: usize = 64 * 1024 * 1024;

/// Most instances one generic declaration may have. Reaching it almost always
/// means a declaration instantiates itself with an ever-growing type.
pub const MAX_INSTANTIATIONS: usize = 64;

/// Generic declarations, kept aside until a use site instantiates them.
#[derive(Default)]
struct Templates {
    structs: HashMap<String, StructDecl>,
    variants: HashMap<String, VariantDecl>,
    fns: HashMap<String, FnDecl>,
    /// Methods added to a generic type by `extension Name<T> { ... }`.
    extensions: HashMap<String, Vec<FnDecl>>,
    /// Protocols a generic type conforms to through `extension Name<T> : P`.
    conformances: HashMap<String, Vec<String>>,
    /// Case name -> generic variants declaring it.
    case_index: HashMap<String, Vec<String>>,
}

/// Where a generic declaration instance came from.
#[derive(Debug, Clone)]
struct Instance {
    template: String,
    args: Vec<ResolvedType>,
}

/// Which output declaration an instantiated body belongs to.
#[derive(Debug, Clone)]
enum BodyHome {
    Function,
    StructMethod(String),
    ExtensionMethod(String),
}

/// A body produced by instantiation that still has to be checked and lowered.
struct PendingBody {
    home: BodyHome,
    decl: FnDecl,
}

/// The method body being checked, when it has an implicit `self`.
#[derive(Debug, Clone)]
struct SelfContext {
    type_name: String,
    is_mut: bool,
    method: String,
}

/// Type checker state
pub struct TypeChecker {
    symbols: SymbolTable,
    errors: Vec<TypeError>,
    current_return_type: Option<ResolvedType>,
    type_aliases: HashMap<String, ResolvedType>,
    expr_depth: usize,
    /// Runtime natives (print, len, push, ...). They accept any arguments and
    /// return an unknown type; a user declaration of the same name shadows them.
    builtins: HashSet<String>,
    /// Every nominal type by name and the declaration form that introduced it.
    type_kinds: HashMap<String, TypeKind>,
    /// Methods per nominal type, from struct bodies, extensions, layers and panels.
    methods: HashMap<String, HashMap<String, MethodInfo>>,
    /// `self` of the method body being checked.
    current_self: Option<SelfContext>,
    /// Resolutions recorded while checking the current body; consumed by lowering.
    resolutions: Resolutions,
    /// Variant types and their cases.
    variants: HashMap<String, VariantInfo>,
    /// Bare case name -> the variants that declare a case of that name.
    case_index: HashMap<String, Vec<String>>,
    /// Generic declarations and everything instantiated from them.
    templates: Templates,
    instances: HashMap<String, Instance>,
    instance_order: Vec<String>,
    instance_structs: HashMap<String, StructDecl>,
    instance_variants: HashMap<String, VariantDecl>,
    instance_fns: HashMap<String, FnDecl>,
    instance_extensions: HashMap<String, ExtensionDecl>,
    instantiation_counts: HashMap<String, usize>,
    pending_bodies: Vec<PendingBody>,
    /// Protocols each nominal type conforms to (declared through extensions
    /// and verified against the protocol's method signatures).
    conformances: HashMap<String, HashSet<String>>,
    /// Every protocol's required methods.
    protocols: HashMap<String, ProtocolInfo>,
    /// Type the enclosing context expects of the expression being inferred,
    /// used to pick the type arguments of `None`, `Ok(x)` and friends.
    expected: Option<ResolvedType>,
    /// Module layout of a multi-file program; `None` for a single file.
    modules: Option<ModuleMap>,
    /// Owning file and visibility of every top-level name.
    owners: HashMap<String, (u32, bool)>,
    /// Owning file and visibility of every method, by (type, method).
    method_owners: HashMap<(String, String), (u32, bool)>,
    /// File of the declaration whose body is being checked.
    current_file: u32,
    /// Names of reference types: `ref struct`s and layers. Strings, arrays
    /// and maps are reference types as well (see `is_reference_type`).
    ref_types: HashSet<String>,
    /// Functions declared `throws`.
    throwing_fns: HashSet<String>,
    /// Whether the function being checked is declared `throws`.
    current_fn_throws: bool,
    /// Name of the function being checked.
    current_fn_name: String,
    /// Nesting depth of `try { }` blocks around the current statement.
    try_depth: usize,
    /// One entry per `action` body being checked: the index of the action's
    /// own scope. A local declared in a scope below it (but above the
    /// global scope) belongs to the enclosing function.
    action_floors: Vec<usize>,
    /// For each action in `action_floors`: the variables of the function
    /// around it that its body has used so far, in first-use order.
    action_captures: Vec<Vec<String>>,
    /// Set while the callee of a direct call `name(args)` is inferred, so a
    /// function name there is a call and not a use as a value.
    callee_position: bool,
    /// Functions declared `extern fn`.
    extern_fns: HashSet<String>,
    /// Set while checking the operand of a `try` expression so the call
    /// inside it is allowed to throw.
    in_try_expr: bool,
}

fn self_ctx_is_none(ctx: &Option<SelfContext>) -> bool {
    ctx.is_none()
}

impl TypeChecker {
    pub fn new() -> Self {
        let mut builtins: HashSet<String> = crate::interpreter::native_names()
            .map(str::to_string)
            .collect();
        builtins.insert("print".to_string());
        Self {
            symbols: SymbolTable::new(),
            errors: Vec::new(),
            current_return_type: None,
            type_aliases: HashMap::new(),
            expr_depth: 0,
            builtins,
            type_kinds: HashMap::new(),
            methods: HashMap::new(),
            current_self: None,
            resolutions: Resolutions::new(),
            variants: HashMap::new(),
            case_index: HashMap::new(),
            templates: Templates::default(),
            instances: HashMap::new(),
            instance_order: Vec::new(),
            instance_structs: HashMap::new(),
            instance_variants: HashMap::new(),
            instance_fns: HashMap::new(),
            instance_extensions: HashMap::new(),
            instantiation_counts: HashMap::new(),
            pending_bodies: Vec::new(),
            conformances: HashMap::new(),
            protocols: HashMap::new(),
            expected: None,
            modules: None,
            owners: HashMap::new(),
            method_owners: HashMap::new(),
            current_file: 0,
            ref_types: HashSet::new(),
            throwing_fns: HashSet::new(),
            current_fn_throws: false,
            current_fn_name: String::new(),
            try_depth: 0,
            action_floors: Vec::new(),
            action_captures: Vec::new(),
            callee_position: false,
            extern_fns: HashSet::new(),
            in_try_expr: false,
        }
    }

    /// Whether values of `ty` are reference counted heap objects.
    fn is_reference_type(&self, ty: &ResolvedType) -> bool {
        match self.resolve_type(ty) {
            ResolvedType::String | ResolvedType::Array(_) | ResolvedType::Map(_, _) => true,
            ResolvedType::Struct(name) => name == "Error" || self.ref_types.contains(&name),
            ResolvedType::Optional(inner) => self.is_reference_type(&inner),
            _ => false,
        }
    }

    /// Whether `ty` may be thrown: a `ref struct` that conforms to `Error`,
    /// or the `Error` existential itself (rethrow).
    fn conforms_to_error(&self, ty: &ResolvedType) -> bool {
        match self.resolve_type(ty) {
            ResolvedType::Struct(name) => {
                name == "Error"
                    || (self.ref_types.contains(&name)
                        && self.conformances.get(&name).is_some_and(|p| p.contains("Error")))
            }
            ResolvedType::Error | ResolvedType::Unknown => true,
            _ => false,
        }
    }

    /// Check a multi-file program: `pub` controls what other files may use,
    /// and `module.item` reaches an item of an imported module.
    pub fn with_modules(modules: ModuleMap) -> Self {
        let mut checker = Self::new();
        checker.modules = Some(modules);
        checker
    }

    fn own(&mut self, name: &str, file: u32, is_pub: bool) {
        self.owners.entry(name.to_string()).or_insert((file, is_pub));
    }

    /// Report a use of top-level `name` from the current file when the
    /// owning module did not make it available.
    fn check_visible(&mut self, name: &str, span: &Span) {
        let modules = match &self.modules {
            Some(m) => m,
            None => return,
        };
        let (owner, is_pub) = match self.owners.get(name) {
            Some(o) => *o,
            None => return,
        };
        if owner == self.current_file {
            return;
        }
        let module = modules.name(owner).to_string();
        if !modules.imports(self.current_file, owner) {
            self.errors.push(TypeError::new(
                format!("'{}' is defined in module '{}', which this file does not import", name, module),
                span,
            ).with_hint(format!("add 'import {};' at the top of the file", module)));
        } else if !is_pub {
            self.errors.push(TypeError::new(
                format!("'{}' is private to module '{}'", name, module),
                span,
            ).with_hint(format!("declare it 'pub' in '{}'", module)));
        }
    }

    /// Like `check_visible`, for a method of `type_name`.
    fn check_method_visible(&mut self, type_name: &str, method: &str, span: &Span) {
        let modules = match &self.modules {
            Some(m) => m,
            None => return,
        };
        let (owner, is_pub) = match self.method_owners.get(&(type_name.to_string(), method.to_string())) {
            Some(o) => *o,
            None => return,
        };
        if owner == self.current_file || is_pub {
            return;
        }
        let module = modules.name(owner).to_string();
        self.errors.push(TypeError::new(
            format!("method '{}' of '{}' is private to module '{}'", method, type_name, module),
            span,
        ).with_hint(format!("declare it 'pub fn' in '{}'", module)));
    }

    /// File id of a module name as seen from the current file, when `name`
    /// is an imported module and nothing else shadows it.
    fn module_named(&self, name: &str) -> Option<u32> {
        let modules = self.modules.as_ref()?;
        if self.symbols.lookup(name).is_some() || self.type_kinds.contains_key(name) {
            return None;
        }
        modules.imported_module(self.current_file, name)
    }

    /// `module.item`: resolve `item` to the top-level name it denotes in that
    /// module, reporting when the module has no such public item.
    fn resolve_module_item(&mut self, module_file: u32, module: &str, item: &str, span: &Span) -> Option<String> {
        match self.owners.get(item) {
            Some((owner, is_pub)) if *owner == module_file => {
                if !*is_pub {
                    self.errors.push(TypeError::new(
                        format!("'{}' is private to module '{}'", item, module),
                        span,
                    ).with_hint(format!("declare it 'pub' in '{}'", module)));
                    return None;
                }
                Some(item.to_string())
            }
            _ => {
                self.errors.push(TypeError::new(
                    format!("module '{}' has no public item '{}'", module, item),
                    span,
                ));
                None
            }
        }
    }

    /// Verify that `type_name` implements every method of `protocol` with a
    /// matching signature, reporting one diagnostic that lists every problem.
    /// Records the conformance when the check passes.
    fn check_conformance(&mut self, type_name: &str, protocol: &str, span: &Span) {
        let info = match self.protocols.get(protocol).cloned() {
            Some(info) => info,
            None => {
                self.errors.push(TypeError::new(format!("undefined protocol '{}'", protocol), span)
                    .with_hint("declare it with 'protocol Name { fn method(...); }'"));
                return;
            }
        };
        let mut problems: Vec<String> = Vec::new();
        for required in &info.methods {
            let found = match self.lookup_method(type_name, &required.name) {
                Some(found) => found.clone(),
                None => {
                    problems.push(format!("missing method '{}'", required.signature()));
                    continue;
                }
            };
            if found.params != required.params || found.ret != required.ret {
                problems.push(format!(
                    "method '{}' has signature '{}' but the protocol requires '{}'",
                    required.name, found.signature(), required.signature()
                ));
                continue;
            }
            if found.is_static != required.is_static {
                problems.push(format!(
                    "method '{}' must {}be 'static' as in the protocol",
                    required.name, if required.is_static { "" } else { "not " }
                ));
                continue;
            }
            if found.is_mut && !required.is_mut {
                problems.push(format!(
                    "method '{}' is 'mut fn' but the protocol declares it 'fn'",
                    required.name
                ));
            }
        }
        if problems.is_empty() {
            self.conformances.entry(type_name.to_string()).or_default().insert(protocol.to_string());
            return;
        }
        self.errors.push(TypeError::new(
            format!("type '{}' does not conform to protocol '{}': {}", type_name, protocol, problems.join("; ")),
            span,
        ).with_hint(format!("implement the listed methods in 'extension {} : {} {{ ... }}'", type_name, protocol)));
    }

    /// Infer `expr` telling it which type the context expects.
    fn infer_expecting(&mut self, expr: &Expr, expected: Option<&ResolvedType>) -> ResolvedType {
        let saved = std::mem::replace(&mut self.expected, expected.cloned());
        let ty = self.infer_expr_type(expr);
        self.expected = saved;
        ty
    }

    /// Resolve a parser type, instantiating generic types on the way.
    fn resolve_parser_type(&mut self, ty: &Type, span: &Span) -> ResolvedType {
        match ty {
            Type::Generic(name, args) => {
                self.check_visible(name, span);
                let args: Vec<ResolvedType> = args.iter().map(|a| self.resolve_parser_type(a, span)).collect();
                match self.instantiate_type(name, args, span) {
                    Some(mangled) => ResolvedType::Struct(mangled),
                    None => ResolvedType::Error,
                }
            }
            Type::Named(name) if self.owners.contains_key(name) && self.modules.is_some() => {
                self.check_visible(name, span);
                if self.type_kinds.get(name) == Some(&TypeKind::Protocol) {
                    self.errors.push(TypeError::new(format!("protocol '{}' cannot be used as a type", name), span)
                        .with_hint(format!("protocols dispatch statically: take a generic parameter bounded by it, 'fn f<T: {}>(x: T)'", name)));
                    return ResolvedType::Error;
                }
                ResolvedType::from_parser_type(ty)
            }
            Type::Named(name) if self.type_kinds.get(name) == Some(&TypeKind::Protocol) => {
                self.errors.push(TypeError::new(
                    format!("protocol '{}' cannot be used as a type", name),
                    span,
                ).with_hint(format!("protocols dispatch statically: take a generic parameter bounded by it, 'fn f<T: {}>(x: T)'", name)));
                ResolvedType::Error
            }
            Type::Named(name) if self.templates.structs.contains_key(name) || self.templates.variants.contains_key(name) => {
                let arity = self.template_type_params(name).len();
                self.errors.push(TypeError::new(
                    format!("generic type '{}' needs {} type argument{}", name, arity, if arity == 1 { "" } else { "s" }),
                    span,
                ).with_hint(format!("write '{}<...>' with concrete types", name)));
                ResolvedType::Error
            }
            Type::Array(inner) => ResolvedType::Array(Box::new(self.resolve_parser_type(inner, span))),
            Type::Optional(inner) => {
                let inner = self.resolve_parser_type(inner, span);
                ResolvedType::Optional(Box::new(inner))
            }
            Type::Function(params, ret) => ResolvedType::Function {
                params: params.iter().map(|p| self.resolve_parser_type(p, span)).collect(),
                ret: Box::new(self.resolve_parser_type(ret, span)),
            },
            Type::Tuple(elems) => ResolvedType::Tuple(elems.iter().map(|e| self.resolve_parser_type(e, span)).collect()),
            other => ResolvedType::from_parser_type(other),
        }
    }

    fn template_type_params(&self, name: &str) -> Vec<TypeParam> {
        if let Some(s) = self.templates.structs.get(name) {
            return s.type_params.clone();
        }
        if let Some(v) = self.templates.variants.get(name) {
            return v.type_params.clone();
        }
        if let Some(f) = self.templates.fns.get(name) {
            return f.type_params.clone();
        }
        Vec::new()
    }

    /// Common bookkeeping before a template is instantiated with `args`:
    /// arity, usable argument types, the instantiation limit and bounds.
    /// Returns the substitution map on success.
    fn prepare_instantiation(&mut self, template: &str, type_params: &[TypeParam], args: &[ResolvedType], span: &Span) -> Option<HashMap<String, Type>> {
        if args.len() != type_params.len() {
            self.errors.push(TypeError::new(
                format!(
                    "'{}' expects {} type argument{}, found {}",
                    template, type_params.len(), if type_params.len() == 1 { "" } else { "s" }, args.len()
                ),
                span,
            ));
            return None;
        }
        if args.iter().any(|a| matches!(a, ResolvedType::Error)) {
            return None;
        }
        let mut map = HashMap::new();
        for (param, arg) in type_params.iter().zip(args) {
            match arg.to_parser_type() {
                Some(ty) if !matches!(arg, ResolvedType::Unknown) => { map.insert(param.name.clone(), ty); }
                _ => {
                    self.errors.push(TypeError::new(
                        format!("cannot instantiate '{}' with the unknown type of its argument for '{}'", template, param.name),
                        span,
                    ).with_hint("add a type annotation so the type argument is known"));
                    return None;
                }
            }
        }
        let count = self.instantiation_counts.entry(template.to_string()).or_insert(0);
        *count += 1;
        if *count > MAX_INSTANTIATIONS {
            self.errors.push(TypeError::new(
                format!("'{}' has more than {} instantiations; a generic declaration probably instantiates itself with an ever-growing type", template, MAX_INSTANTIATIONS),
                span,
            ));
            return None;
        }
        let mut ok = true;
        for (param, arg) in type_params.iter().zip(args) {
            for bound in &param.bounds {
                if !self.check_bound(template, param, bound, arg, span) {
                    ok = false;
                }
            }
        }
        if ok { Some(map) } else { None }
    }

    /// Whether `arg` satisfies the bound `T: bound` of `template`.
    fn check_bound(&mut self, template: &str, param: &TypeParam, bound: &str, arg: &ResolvedType, span: &Span) -> bool {
        if self.type_kinds.get(bound) != Some(&TypeKind::Protocol) {
            self.errors.push(TypeError::new(
                format!("undefined protocol '{}' in the bound of type parameter '{}' of '{}'", bound, param.name, template),
                &param.span,
            ));
            return false;
        }
        if self.conforms(arg, bound) {
            return true;
        }
        self.errors.push(TypeError::new(
            format!(
                "type '{}' does not conform to protocol '{}', required by type parameter '{}' of '{}'",
                arg.display_name(), bound, param.name, template
            ),
            span,
        ).with_hint(format!("declare 'extension {} : {} {{ ... }}' implementing the protocol's methods", arg.display_name(), bound)));
        false
    }

    /// Whether a type is declared to conform to a protocol.
    fn conforms(&self, ty: &ResolvedType, protocol: &str) -> bool {
        match ty {
            ResolvedType::Struct(name) => self.conformances.get(name).map(|p| p.contains(protocol)).unwrap_or(false),
            ResolvedType::Error | ResolvedType::Unknown => true,
            _ => false,
        }
    }

    /// Instantiate the generic struct or variant `name` with `args`. Returns
    /// the instance's name (`Box__int`), registering it on first use.
    fn instantiate_type(&mut self, name: &str, args: Vec<ResolvedType>, span: &Span) -> Option<String> {
        let mangled = mangle_instance(name, &args);
        if self.instances.contains_key(&mangled) {
            return Some(mangled);
        }
        let (struct_template, variant_template) = (self.templates.structs.get(name).cloned(), self.templates.variants.get(name).cloned());
        let type_params = match (&struct_template, &variant_template) {
            (Some(s), _) => s.type_params.clone(),
            (_, Some(v)) => v.type_params.clone(),
            (None, None) => {
                self.errors.push(TypeError::new(format!("undefined generic type '{}'", name), span));
                return None;
            }
        };
        let map = self.prepare_instantiation(name, &type_params, &args, span)?;
        self.instances.insert(mangled.clone(), Instance { template: name.to_string(), args });
        self.instance_order.push(mangled.clone());
        let template_file = match (&struct_template, &variant_template) {
            (Some(s), _) => s.span.file,
            (_, Some(v)) => v.span.file,
            _ => self.current_file,
        };
        let saved_file = std::mem::replace(&mut self.current_file, template_file);
        let empty = Resolutions::new();
        let subst = Lowerer::with_subst(&empty, &map);
        let subst_fields = |fields: &[Field]| -> Vec<Field> { subst.fields(fields) };

        if let Some(s) = struct_template {
            let methods: Vec<FnDecl> = s.methods.iter().map(|m| subst.fn_decl(m)).collect();
            let inst = StructDecl {
                name: mangled.clone(),
                type_params: Vec::new(),
                fields: subst_fields(&s.fields),
                methods: Vec::new(),
                is_pub: s.is_pub,
                is_ref: s.is_ref,
                span: s.span,
            };
            if s.is_ref {
                self.ref_types.insert(mangled.clone());
            }
            self.register_struct(&inst);
            for method in &methods {
                self.register_method(&mangled, method);
                self.pending_bodies.push(PendingBody { home: BodyHome::StructMethod(mangled.clone()), decl: method.clone() });
            }
            self.instance_structs.insert(mangled.clone(), inst);
        } else if let Some(v) = variant_template {
            let inst = VariantDecl {
                name: mangled.clone(),
                type_params: Vec::new(),
                cases: v.cases.iter().map(|c| crate::parser::VariantCase {
                    name: c.name.clone(),
                    fields: subst_fields(&c.fields),
                    span: c.span,
                }).collect(),
                is_pub: v.is_pub,
                span: v.span,
            };
            self.register_variant_inner(&inst, true);
            self.instance_variants.insert(mangled.clone(), inst);
        }

        // Methods and conformances contributed by `extension Name<T>`.
        if let Some(methods) = self.templates.extensions.get(name).cloned() {
            let methods: Vec<FnDecl> = methods.iter().map(|m| subst.fn_decl(m)).collect();
            for method in &methods {
                self.register_method(&mangled, method);
                self.pending_bodies.push(PendingBody { home: BodyHome::ExtensionMethod(mangled.clone()), decl: method.clone() });
            }
            self.instance_extensions.insert(mangled.clone(), ExtensionDecl {
                target: mangled.clone(),
                type_params: Vec::new(),
                protocols: self.templates.conformances.get(name).cloned().unwrap_or_default(),
                methods: Vec::new(),
                span: *span,
            });
        }
        if let Some(protocols) = self.templates.conformances.get(name).cloned() {
            for protocol in protocols {
                self.check_conformance(&mangled, &protocol, span);
            }
        }
        self.current_file = saved_file;
        Some(mangled)
    }

    /// Instantiate the generic function `name` with `args`; returns the
    /// instance name and its signature.
    fn instantiate_fn(&mut self, name: &str, args: Vec<ResolvedType>, span: &Span) -> Option<(String, Vec<ResolvedType>, ResolvedType)> {
        let template = self.templates.fns.get(name).cloned()?;
        let mangled = mangle_instance(name, &args);
        if !self.instances.contains_key(&mangled) {
            let map = self.prepare_instantiation(name, &template.type_params, &args, span)?;
            self.instances.insert(mangled.clone(), Instance { template: name.to_string(), args });
            self.instance_order.push(mangled.clone());
            let empty = Resolutions::new();
            let inst = FnDecl {
                name: mangled.clone(),
                type_params: Vec::new(),
                ..Lowerer::with_subst(&empty, &map).fn_decl(&template)
            };
            let saved_file = std::mem::replace(&mut self.current_file, template.span.file);
            self.register_function(&inst);
            self.current_file = saved_file;
            self.pending_bodies.push(PendingBody { home: BodyHome::Function, decl: inst });
        }
        match self.symbols.lookup_function(&mangled).cloned() {
            Some(ResolvedType::Function { params, ret }) => Some((mangled, params, *ret)),
            _ => None,
        }
    }

    /// Bind type parameters by matching a declared type against an actual one.
    /// Returns false on a definite conflict (reported by the caller).
    fn unify(&self, declared: &Type, actual: &ResolvedType, params: &[TypeParam], map: &mut HashMap<String, ResolvedType>) -> bool {
        if matches!(actual, ResolvedType::Unknown | ResolvedType::Error) {
            return true;
        }
        match declared {
            Type::Named(name) if params.iter().any(|p| &p.name == name) => match map.get(name) {
                Some(bound) => bound.is_assignable_from(actual) || actual.is_assignable_from(bound),
                None => {
                    map.insert(name.clone(), actual.clone());
                    true
                }
            },
            Type::Generic(name, declared_args) => match actual {
                ResolvedType::Struct(instance) => match self.instances.get(instance) {
                    Some(inst) if &inst.template == name && inst.args.len() == declared_args.len() => {
                        let actual_args = inst.args.clone();
                        declared_args.iter().zip(actual_args.iter()).all(|(d, a)| self.unify(d, a, params, map))
                    }
                    _ => false,
                },
                _ => false,
            },
            Type::Array(inner) => match actual {
                ResolvedType::Array(a) => self.unify(inner, a, params, map),
                _ => false,
            },
            Type::Optional(inner) => match actual {
                ResolvedType::Optional(a) => self.unify(inner, a, params, map),
                other => self.unify(inner, other, params, map),
            },
            Type::Function(ps, ret) => match actual {
                ResolvedType::Function { params: aps, ret: aret } if aps.len() == ps.len() => {
                    ps.iter().zip(aps.iter()).all(|(d, a)| self.unify(d, a, params, map)) && self.unify(ret, aret, params, map)
                }
                _ => false,
            },
            Type::Tuple(elems) => match actual {
                ResolvedType::Tuple(aelems) if aelems.len() == elems.len() => {
                    elems.iter().zip(aelems.iter()).all(|(d, a)| self.unify(d, a, params, map))
                }
                _ => false,
            },
            _ => true,
        }
    }

    /// Type arguments of `expected` when it is an instance of `template`.
    fn expected_instance_args(&self, expected: Option<&ResolvedType>, template: &str) -> Option<Vec<ResolvedType>> {
        match expected {
            Some(ResolvedType::Struct(name)) => {
                let inst = self.instances.get(name)?;
                if inst.template == template { Some(inst.args.clone()) } else { None }
            }
            _ => None,
        }
    }

    /// Bind the type parameters of a generic declaration from the expected
    /// type (when it is an instance of it), then from the argument expressions
    /// matched against their declared types. Each argument is inferred once,
    /// with the expectation its parameter gives when that is already known.
    /// Returns the bound type arguments in declaration order and the inferred
    /// argument types, or None after reporting what could not be inferred.
    #[allow(clippy::too_many_arguments)]
    fn infer_type_args(
        &mut self,
        template: &str,
        type_params: &[TypeParam],
        declared: &[Type],
        args: &[Expr],
        expected: Option<&ResolvedType>,
        declared_ret: Option<&Type>,
        span: &Span,
    ) -> Option<(Vec<ResolvedType>, Vec<ResolvedType>)> {
        let mut map: HashMap<String, ResolvedType> = HashMap::new();
        if let Some(expected_args) = self.expected_instance_args(expected, template) {
            for (param, arg) in type_params.iter().zip(expected_args) {
                map.insert(param.name.clone(), arg);
            }
        } else if let (Some(ret), Some(expected)) = (declared_ret, expected) {
            self.unify(ret, expected, type_params, &mut map);
        }
        if declared.len() != args.len() {
            self.errors.push(TypeError::new(
                format!("expected {} arguments, found {}", declared.len(), args.len()),
                span,
            ));
            for arg in args {
                self.infer_expr_type(arg);
            }
            return None;
        }
        let mut arg_types = Vec::with_capacity(args.len());
        for (decl_ty, arg) in declared.iter().zip(args) {
            let expectation = self.substitute_known(decl_ty, type_params, &map);
            let arg_ty = self.infer_expecting(arg, expectation.as_ref());
            if !self.unify(decl_ty, &arg_ty, type_params, &mut map) {
                self.errors.push(TypeError::new(
                    format!(
                        "argument of type '{}' does not fit parameter type '{}' of '{}'",
                        arg_ty.display_name(), Self::type_text(decl_ty), template
                    ),
                    &arg.span(),
                ));
                return None;
            }
            arg_types.push(arg_ty);
        }
        let mut type_args = Vec::with_capacity(type_params.len());
        for param in type_params {
            match map.get(&param.name) {
                Some(ty) => type_args.push(ty.clone()),
                None => {
                    self.errors.push(TypeError::new(
                        format!("cannot infer type parameter '{}' of '{}'", param.name, template),
                        span,
                    ).with_hint("add a type annotation to the variable, parameter or return type that receives this value"));
                    return None;
                }
            }
        }
        Some((type_args, arg_types))
    }

    /// Resolve `declared` with the type parameters bound so far; None when it
    /// still mentions an unbound parameter.
    fn substitute_known(&mut self, declared: &Type, params: &[TypeParam], map: &HashMap<String, ResolvedType>) -> Option<ResolvedType> {
        let mut subst: HashMap<String, Type> = HashMap::new();
        for param in params {
            let bound = map.get(&param.name)?;
            subst.insert(param.name.clone(), bound.to_parser_type()?);
        }
        let empty = Resolutions::new();
        let concrete = Lowerer::with_subst(&empty, &subst).ty(declared);
        if Self::mentions_any(&concrete, params) {
            return None;
        }
        let span = Span::default();
        Some(self.resolve_parser_type(&concrete, &span))
    }

    fn mentions_any(ty: &Type, params: &[TypeParam]) -> bool {
        match ty {
            Type::Named(n) => params.iter().any(|p| &p.name == n),
            Type::Generic(_, args) => args.iter().any(|a| Self::mentions_any(a, params)),
            Type::Array(inner) | Type::Optional(inner) => Self::mentions_any(inner, params),
            Type::Function(ps, ret) => ps.iter().any(|p| Self::mentions_any(p, params)) || Self::mentions_any(ret, params),
            Type::Tuple(elems) => elems.iter().any(|e| Self::mentions_any(e, params)),
            _ => false,
        }
    }

    /// Source-like spelling of a parser type for diagnostics.
    fn type_text(ty: &Type) -> String {
        match ty {
            Type::Named(n) => n.clone(),
            Type::Generic(n, args) => format!("{}<{}>", n, args.iter().map(Self::type_text).collect::<Vec<_>>().join(", ")),
            Type::Array(inner) => format!("[{}]", Self::type_text(inner)),
            Type::Optional(inner) => format!("{}?", Self::type_text(inner)),
            Type::Function(ps, ret) => format!("fn({}) -> {}", ps.iter().map(Self::type_text).collect::<Vec<_>>().join(", "), Self::type_text(ret)),
            Type::Tuple(elems) => format!("({})", elems.iter().map(Self::type_text).collect::<Vec<_>>().join(", ")),
            other => ResolvedType::from_parser_type(other).display_name(),
        }
    }

    /// Compare precomputed argument types against parameter types.
    fn check_arg_types(&mut self, params: &[ResolvedType], arg_types: &[ResolvedType], span: &Span) {
        for (i, (param, arg_ty)) in params.iter().zip(arg_types).enumerate() {
            if !param.is_assignable_from(arg_ty) {
                self.errors.push(TypeError::new(
                    format!(
                        "argument {} type mismatch: expected '{}', found '{}'",
                        i + 1, param.display_name(), arg_ty.display_name()
                    ),
                    span,
                ));
            }
        }
    }

    /// A call of a generic function: infer its type arguments, instantiate
    /// it and record the renamed callee.
    fn check_generic_call(&mut self, name: &str, args: &[Expr], expected: Option<&ResolvedType>, span: &Span) -> ResolvedType {
        let template = match self.templates.fns.get(name).cloned() {
            Some(t) => t,
            None => return ResolvedType::Error,
        };
        let declared: Vec<Type> = template.params.iter().map(|p| p.ty.clone()).collect();
        let (type_args, arg_types) = match self.infer_type_args(name, &template.type_params, &declared, args, expected, template.return_type.as_ref(), span) {
            Some(x) => x,
            None => return ResolvedType::Error,
        };
        match self.instantiate_fn(name, type_args, span) {
            Some((mangled, params, ret)) => {
                self.check_arg_types(&params, &arg_types, span);
                self.record(SiteKind::Call, *span, Resolution::StaticCall { mangled });
                ret
            }
            None => ResolvedType::Error,
        }
    }

    /// Construction of a case of a generic variant (`Some(1)`, `None`,
    /// `Option.None`, `Result.Ok(x)`): infer the type arguments from the
    /// payload and the expected type, instantiate, then construct.
    fn check_generic_case(&mut self, template: &str, case_name: &str, args: Option<&[Expr]>, expected: Option<&ResolvedType>, kind: SiteKind, span: &Span) -> ResolvedType {
        let v = match self.templates.variants.get(template).cloned() {
            Some(v) => v,
            None => return ResolvedType::Error,
        };
        let case = match v.cases.iter().find(|c| c.name == case_name).cloned() {
            Some(c) => c,
            None => {
                self.errors.push(TypeError::new(format!("variant '{}' has no case '{}'", template, case_name), span));
                return ResolvedType::Error;
            }
        };
        let declared: Vec<Type> = case.fields.iter().map(|f| f.ty.clone()).collect();
        let ret = Type::Generic(template.to_string(), v.type_params.iter().map(|p| Type::Named(p.name.clone())).collect());
        let (type_args, arg_types) = match args {
            Some(args) => match self.infer_type_args(template, &v.type_params, &declared, args, expected, Some(&ret), span) {
                Some(x) => x,
                None => return ResolvedType::Error,
            },
            None => {
                if !case.fields.is_empty() {
                    self.errors.push(TypeError::new(
                        format!("case '{}' of '{}' carries {} value{}; construct it as '{}(...)'",
                            case_name, template, case.fields.len(), if case.fields.len() == 1 { "" } else { "s" }, case_name),
                        span,
                    ));
                    return ResolvedType::Error;
                }
                match self.infer_type_args(template, &v.type_params, &[], &[], expected, Some(&ret), span) {
                    Some(x) => x,
                    None => return ResolvedType::Error,
                }
            }
        };
        let mangled = match self.instantiate_type(template, type_args, span) {
            Some(m) => m,
            None => return ResolvedType::Error,
        };
        let variant = match self.variants.get(&mangled).cloned() {
            Some(v) => v,
            None => return ResolvedType::Error,
        };
        let case = match variant.case(case_name).cloned() {
            Some(c) => c,
            None => return ResolvedType::Error,
        };
        let ctor = variant.mangle_case(case_name);
        match args {
            Some(_) => {
                let params: Vec<ResolvedType> = case.fields.iter().map(|(_, t)| t.clone()).collect();
                self.check_arg_types(&params, &arg_types, span);
                self.record(SiteKind::Call, *span, Resolution::StaticCall { mangled: ctor });
            }
            None => self.record(kind, *span, Resolution::Rename { mangled: ctor }),
        }
        ResolvedType::Struct(mangled)
    }

    /// A struct literal of a generic struct: infer the type arguments from
    /// the field values, instantiate and record the renamed struct.
    fn check_generic_struct_lit(&mut self, name: &str, fields: &[(String, Expr)], expected: Option<&ResolvedType>, span: &Span) -> ResolvedType {
        let template = match self.templates.structs.get(name).cloned() {
            Some(t) => t,
            None => return ResolvedType::Error,
        };
        let mut declared = Vec::new();
        let mut values = Vec::new();
        for (field_name, value) in fields {
            match template.fields.iter().find(|f| &f.name == field_name) {
                Some(f) => { declared.push(f.ty.clone()); values.push(value.clone()); }
                None => {
                    self.errors.push(TypeError::new(format!("struct '{}' has no field '{}'", name, field_name), span));
                    self.infer_expr_type(value);
                }
            }
        }
        let ret = Type::Generic(name.to_string(), template.type_params.iter().map(|p| Type::Named(p.name.clone())).collect());
        let (type_args, value_types) = match self.infer_type_args(name, &template.type_params, &declared, &values, expected, Some(&ret), span) {
            Some(x) => x,
            None => return ResolvedType::Error,
        };
        let mangled = match self.instantiate_type(name, type_args, span) {
            Some(m) => m,
            None => return ResolvedType::Error,
        };
        let info = match self.symbols.lookup_struct(&mangled).cloned() {
            Some(info) => info,
            None => return ResolvedType::Error,
        };
        for ((field_name, _), value_ty) in fields.iter().zip(value_types) {
            if let Some(expected_ty) = info.fields.get(field_name) {
                if !expected_ty.is_assignable_from(&value_ty) {
                    self.errors.push(TypeError::new(
                        format!("field '{}' expects '{}', found '{}'", field_name, expected_ty.display_name(), value_ty.display_name()),
                        span,
                    ));
                }
            }
        }
        self.record(SiteKind::StructLit, *span, Resolution::Rename { mangled: mangled.clone() });
        ResolvedType::Struct(mangled)
    }

    /// Check every instantiated body produced so far, including the ones
    /// instantiation of those bodies produces in turn.
    fn drain_pending_bodies(&mut self) {
        loop {
            let pending = std::mem::take(&mut self.pending_bodies);
            if pending.is_empty() {
                break;
            }
            for body in pending {
                match body.home {
                    BodyHome::Function => {
                        let lowered = self.check_function(&body.decl);
                        self.instance_fns.insert(body.decl.name.clone(), lowered);
                    }
                    BodyHome::StructMethod(owner) => {
                        let lowered = self.check_method(&owner, &body.decl);
                        if let Some(s) = self.instance_structs.get_mut(&owner) {
                            s.methods.push(lowered);
                        }
                    }
                    BodyHome::ExtensionMethod(owner) => {
                        let lowered = self.check_method(&owner, &body.decl);
                        if let Some(e) = self.instance_extensions.get_mut(&owner) {
                            e.methods.push(lowered);
                        }
                    }
                }
            }
        }
    }

    /// Resolve a bare case name such as `Ok` or `None` to its variant. An
    /// ambiguous name is reported and yields `None`.
    fn resolve_bare_case(&mut self, name: &str, span: &Span) -> Option<(VariantInfo, CaseInfo)> {
        let owners = self.case_index.get(name)?.clone();
        if owners.len() > 1 {
            let qualified: Vec<String> = owners.iter().map(|v| format!("'{}.{}'", v, name)).collect();
            self.errors.push(TypeError::new(
                format!(
                    "ambiguous case '{}': it belongs to {}; qualify it as {}",
                    name,
                    owners.iter().map(|v| format!("'{}'", v)).collect::<Vec<_>>().join(" and "),
                    qualified.join(" or ")
                ),
                span,
            ));
            return None;
        }
        let variant = self.variants.get(&owners[0])?.clone();
        let case = variant.case(name)?.clone();
        Some((variant, case))
    }

    /// Resolve a bare case name of a generic variant (`Some`, `None`, `Ok`).
    fn resolve_template_case(&mut self, name: &str, span: &Span) -> Option<String> {
        let owners = self.templates.case_index.get(name)?.clone();
        if owners.len() > 1 {
            self.errors.push(TypeError::new(
                format!(
                    "ambiguous case '{}': it belongs to {}; qualify it as {}",
                    name,
                    owners.iter().map(|v| format!("'{}'", v)).collect::<Vec<_>>().join(" and "),
                    owners.iter().map(|v| format!("'{}.{}'", v, name)).collect::<Vec<_>>().join(" or ")
                ),
                span,
            ));
            return None;
        }
        Some(owners[0].clone())
    }

    /// Type check a variant case construction and record how it lowers.
    /// `args` is `None` for a bare `Case` / `Type.Case` without parentheses.
    fn check_case_construction(&mut self, variant: &VariantInfo, case: &CaseInfo, args: Option<&[Expr]>, kind: SiteKind, span: &Span) -> ResolvedType {
        let mangled = variant.mangle_case(&case.name);
        match args {
            None if case.fields.is_empty() => {
                self.record(kind, *span, Resolution::Rename { mangled });
            }
            None => {
                self.errors.push(TypeError::new(
                    format!(
                        "case '{}' of '{}' carries {} value{}; construct it as '{}({})'",
                        case.name, variant.name, case.fields.len(), if case.fields.len() == 1 { "" } else { "s" },
                        case.name, case.fields.iter().map(|(_, t)| t.display_name()).collect::<Vec<_>>().join(", ")
                    ),
                    span,
                ));
                return ResolvedType::Error;
            }
            Some(args) => {
                let params: Vec<ResolvedType> = case.fields.iter().map(|(_, t)| t.clone()).collect();
                self.check_args(&params, args, span);
                self.record(SiteKind::Call, *span, Resolution::StaticCall { mangled });
            }
        }
        ResolvedType::Struct(variant.name.clone())
    }

    fn record(&mut self, kind: SiteKind, span: Span, resolution: Resolution) {
        self.resolutions.insert(SiteKey::new(kind, span), resolution);
    }

    /// Whether `name` denotes a nominal type at this point (and no variable
    /// of that name shadows it).
    fn is_type_name(&self, name: &str) -> bool {
        self.type_kinds.contains_key(name)
            && !matches!(self.symbols.lookup(name), Some(sym) if sym.kind != SymbolKind::Struct)
    }

    /// Type of the field `name` of `self`, when a method body is being
    /// checked and `self`'s type has such a field.
    fn implicit_self_field(&self, name: &str) -> Option<ResolvedType> {
        let ctx = self.current_self.as_ref()?;
        self.symbols.lookup_struct(&ctx.type_name)?.fields.get(name).cloned()
    }

    /// Whether a symbol declared in scope `scope` belongs to the function
    /// around the action being checked (and so is captured by it).
    fn is_captured_scope(&self, scope: usize) -> bool {
        matches!(self.action_floors.last(), Some(floor) if scope >= 1 && scope < *floor)
    }

    /// Record the use of the variable `name`, declared in scope `scope`, in
    /// every enclosing action that does not declare it itself.
    fn note_capture(&mut self, name: &str, scope: usize) {
        if scope == 0 {
            return;
        }
        for (floor, captures) in self.action_floors.iter().zip(self.action_captures.iter_mut()) {
            if scope < *floor && !captures.iter().any(|c| c == name) {
                captures.push(name.to_string());
            }
        }
    }

    /// Record a use of `self` in every enclosing action.
    fn note_self_capture(&mut self) {
        for captures in self.action_captures.iter_mut() {
            if !captures.iter().any(|c| c == "self") {
                captures.push("self".to_string());
            }
        }
    }

    /// A `ref struct` or layer instance: an object that every holder shares,
    /// so a change made through a captured reference is seen by all.
    fn is_shared_object(&self, ty: &ResolvedType) -> bool {
        match self.resolve_type(ty) {
            ResolvedType::Struct(name) => self.ref_types.contains(&name),
            _ => false,
        }
    }

    /// Check that `target` may be assigned to: its root must be a mutable
    /// variable, or `self` inside a `mut` method.
    fn check_assignable(&mut self, target: &Expr) {
        match target {
            Expr::Identifier(name, span) if self.symbols.lookup(name).is_none() && self.implicit_self_field(name).is_some() => {
                self.check_assignable(&Expr::SelfRef(*span));
            }
            Expr::Identifier(name, span) => {
                if let Some((scope, sym)) = self.symbols.lookup_with_scope(name) {
                    let captured = matches!(sym.kind, SymbolKind::Variable | SymbolKind::Parameter)
                        && self.is_captured_scope(scope);
                    let ty = sym.ty.clone();
                    if captured && !self.is_shared_object(&ty) {
                        // The action holds its own copy: a change would be
                        // lost when the action returns.
                        // A value is the action's own copy, so the change
                        // would be lost. An array or map is shared, but
                        // changing one from inside an action is not
                        // supported yet.
                        let message = if self.is_reference_type(&ty) {
                            format!("cannot change '{}' inside an action: an action can read an array or map from around it, not change it", name)
                        } else {
                            format!("cannot change '{}' inside an action: the action has its own copy of it", name)
                        };
                        self.errors.push(TypeError::new(message, span)
                            .with_hint("keep state that an action changes in a 'ref struct'".to_string()));
                        return;
                    }
                }
                if let Some(sym) = self.symbols.lookup(name) {
                    if !sym.mutable {
                        let what = if sym.kind == SymbolKind::Parameter { "parameter" } else { "immutable variable" };
                        self.errors.push(TypeError::new(
                            format!("cannot assign to {} '{}'; declare it with 'let mut'", what, name),
                            span,
                        ));
                    }
                }
            }
            Expr::SelfRef(span) => {
                let ctx = self.current_self.clone();
                if let (Some(ctx), false) = (&ctx, self.action_floors.is_empty()) {
                    if !self.is_shared_object(&ResolvedType::Struct(ctx.type_name.clone())) {
                        self.errors.push(TypeError::new(
                            "cannot change 'self' inside an action: the action has its own copy of it",
                            span,
                        ).with_hint("keep state that an action changes in a 'ref struct'".to_string()));
                        return;
                    }
                    // A layer or `ref struct` is shared, and the action
                    // runs after the method that made it has returned: it
                    // may change the object whether or not that method is
                    // a `mut fn`.
                    return;
                }
                match ctx {
                    Some(ctx) if !ctx.is_mut => self.errors.push(TypeError::new(
                        format!(
                            "cannot assign through 'self' in method '{}' of '{}'; declare it with 'mut fn'",
                            ctx.method, ctx.type_name
                        ),
                        span,
                    )),
                    _ => {}
                }
            }
            Expr::Member(obj, _, _) | Expr::OptionalChain(obj, _, _) | Expr::Index(obj, _, _) => {
                self.check_assignable(obj)
            }
            other => self.errors.push(TypeError::new("invalid assignment target", &other.span())),
        }
    }

    /// Whether `expr` denotes a place in memory (a variable, field, element or `self`).
    fn is_place(expr: &Expr) -> bool {
        match expr {
            Expr::Identifier(_, _) | Expr::SelfRef(_) => true,
            Expr::Member(obj, _, _) | Expr::Index(obj, _, _) => Self::is_place(obj),
            _ => false,
        }
    }

    /// Check a call `receiver.method(args)` or `Type.method(args)` and
    /// record how it dispatches. Returns `None` when `receiver.method` is not
    /// a method, so the caller falls back to treating it as a field access.
    fn check_method_call(&mut self, receiver: &Expr, method: &str, args: &[Expr], call_span: &Span, member_span: &Span) -> Option<ResolvedType> {
        // Qualified call into an imported module: module.function(args)
        if let Expr::Identifier(module, _) = receiver {
            if let Some(module_file) = self.module_named(module) {
                let module = module.clone();
                let item = match self.resolve_module_item(module_file, &module, method, member_span) {
                    Some(item) => item,
                    None => return Some(ResolvedType::Error),
                };
                let callee = Expr::Call(Box::new(Expr::Identifier(item.clone(), *member_span)), args.to_vec(), *call_span);
                let ty = self.infer_expr_type(&callee);
                // The inner call may have resolved itself (generic instance, constructor).
                if !self.resolutions.contains_key(&SiteKey::new(SiteKind::Call, *call_span)) {
                    self.record(SiteKind::Call, *call_span, Resolution::StaticCall { mangled: item });
                }
                return Some(ty);
            }
        }
        // Static call on a type name: Type.method(args)
        if let Expr::Identifier(type_name, _) = receiver {
            if self.symbols.lookup(type_name).is_none() && self.templates.variants.contains_key(type_name) {
                self.check_visible(type_name, member_span);
                let expected = self.expected.take();
                return Some(self.check_generic_case(type_name, method, Some(args), expected.as_ref(), SiteKind::Call, call_span));
            }
            if self.is_type_name(type_name) {
                self.check_visible(type_name, member_span);
                if let Some(variant) = self.variants.get(type_name).cloned() {
                    if let Some(case) = variant.case(method).cloned() {
                        return Some(self.check_case_construction(&variant, &case, Some(args), SiteKind::Call, call_span));
                    }
                }
                let info = self.lookup_method(type_name, method).cloned();
                return Some(match info {
                    Some(info) if info.is_static => {
                        self.check_method_visible(type_name, method, member_span);
                        self.check_args(&info.params, args, call_span);
                        self.record(SiteKind::Call, *call_span, Resolution::StaticCall {
                            mangled: Self::mangle_method(type_name, method),
                        });
                        info.ret
                    }
                    Some(_) => {
                        self.errors.push(TypeError::new(
                            format!("method '{}' of '{}' needs a receiver; call it on a value of type '{}'", method, type_name, type_name),
                            member_span,
                        ));
                        ResolvedType::Error
                    }
                    None => {
                        self.errors.push(TypeError::new(
                            format!("type '{}' has no static method '{}'", type_name, method),
                            member_span,
                        ));
                        ResolvedType::Error
                    }
                });
            }
        }

        let receiver_ty = self.infer_expr_type(receiver);
        // Arrays, strings and maps (also behind a type alias) have
        // compiler-known methods.
        let resolved = self.resolve_type(&receiver_ty);
        if matches!(resolved, ResolvedType::Array(_) | ResolvedType::String | ResolvedType::Map(_, _)) {
            return self.check_builtin_method(&resolved, receiver, method, args, call_span, member_span);
        }
        if resolved == ResolvedType::Unknown && BUILTIN_METHODS.iter().any(|(_, m, _)| *m == method) {
            // A runtime function's result has no static type, so the method
            // cannot be resolved; say how to fix it instead of "no field".
            for arg in args {
                self.infer_expr_type(arg);
            }
            self.errors.push(TypeError::new(
                format!("cannot call '{}' here: the type of the value before '.{}' is not known", method, method),
                member_span,
            ).with_hint("give the variable a type, for example 'let parts: [string] = ...'".to_string()));
            return Some(ResolvedType::Error);
        }
        let type_name = match &receiver_ty {
            ResolvedType::Struct(name) => name.clone(),
            _ => return None,
        };
        let info = self.lookup_method(&type_name, method)?.clone();
        self.check_method_visible(&type_name, method, member_span);
        if info.is_static {
            self.errors.push(TypeError::new(
                format!("'{}' is a static method of '{}'; call it as '{}.{}(...)'", method, type_name, type_name, method),
                member_span,
            ));
            return Some(ResolvedType::Error);
        }
        if info.is_mut {
            if !Self::is_place(receiver) {
                self.errors.push(TypeError::new(
                    format!("cannot call mut method '{}' on a temporary value of type '{}'", method, type_name),
                    member_span,
                ));
            } else {
                let before = self.errors.len();
                self.check_assignable(receiver);
                // Reword the assignment diagnostics for the call site.
                for err in self.errors.iter_mut().skip(before) {
                    if let Some(rest) = err.message.strip_prefix("cannot assign to ") {
                        err.message = format!("cannot call mut method '{}' on {}", method, rest);
                    } else if err.message.starts_with("cannot assign through 'self'") {
                        err.message = err.message.replacen("cannot assign through 'self'", &format!("cannot call mut method '{}' on 'self'", method), 1);
                    }
                }
            }
        }
        self.check_args(&info.params, args, call_span);
        self.record(SiteKind::Call, *call_span, Resolution::MethodCall { type_name });
        Some(info.ret)
    }

    /// Check `receiver.method(args)` where the receiver is an array, a
    /// string or a map. These methods are known to the compiler and map to
    /// the runtime's free functions (`BUILTIN_METHODS`). Returns `None` for
    /// any other receiver type.
    fn check_builtin_method(&mut self, receiver_ty: &ResolvedType, receiver: &Expr, method: &str, args: &[Expr], call_span: &Span, member_span: &Span) -> Option<ResolvedType> {
        let kind = match receiver_ty {
            ResolvedType::Array(_) => BUILTIN_ARRAY,
            ResolvedType::String => BUILTIN_STRING,
            ResolvedType::Map(_, _) => BUILTIN_MAP,
            _ => return None,
        };
        if builtin_method(kind, method).is_none() {
            for arg in args {
                self.infer_expr_type(arg);
            }
            self.errors.push(TypeError::new(
                format!("'{}' has no method '{}'", receiver_ty.display_name(), method),
                member_span,
            ).with_hint(format!("its methods are: {}", builtin_method_names(kind).join(", "))));
            return Some(ResolvedType::Error);
        }
        let ret = match (receiver_ty, method) {
            (ResolvedType::Array(elem), "push") => {
                // Same rule as `a[i] = x`: the array must be a mutable place.
                if !Self::is_place(receiver) {
                    self.errors.push(TypeError::new(
                        format!("cannot call 'push' on a temporary value of type '{}'", receiver_ty.display_name()),
                        member_span,
                    ));
                } else {
                    let before = self.errors.len();
                    self.check_assignable(receiver);
                    for err in self.errors.iter_mut().skip(before) {
                        if let Some(rest) = err.message.strip_prefix("cannot assign to ") {
                            err.message = format!("cannot call 'push' on {}", rest);
                        } else if err.message.starts_with("cannot assign through 'self'") {
                            err.message = err.message.replacen("cannot assign through 'self'", "cannot call 'push' on a field of 'self'", 1);
                        }
                    }
                }
                let params = [(**elem).clone()];
                self.check_args(&params, args, call_span);
                ResolvedType::Void
            }
            _ => {
                // len
                self.check_args(&[], args, call_span);
                ResolvedType::Int
            }
        };
        self.record(SiteKind::Call, *call_span, Resolution::MethodCall { type_name: kind.to_string() });
        Some(ret)
    }

    /// Whether a function type uses only types C and REOX pass the same
    /// way: numbers, bool, and nothing for the result.
    fn is_c_plain_function(&self, ty: &ResolvedType) -> bool {
        let plain = |t: &ResolvedType| {
            let t = self.resolve_type(t);
            t.is_integer() || matches!(t, ResolvedType::Float | ResolvedType::Bool)
        };
        match ty {
            ResolvedType::Function { params, ret } => {
                params.iter().all(plain) && (plain(ret) || self.resolve_type(ret) == ResolvedType::Void)
            }
            _ => false,
        }
    }

    /// Why the function `name` cannot be used as a value, if it cannot.
    fn function_value_error(&self, name: &str, ty: &ResolvedType) -> Option<String> {
        if self.throwing_fns.contains(name) {
            return Some(format!("'{}' throws and cannot be used as a value; call it with 'try'", name));
        }
        if self.extern_fns.contains(name) && !self.is_c_plain_function(ty) {
            return Some(format!(
                "extern fn '{}' cannot be used as a value: only C functions that take and return numbers and bool can",
                name
            ));
        }
        None
    }

    /// Whether `name` resolves here to a function declared with `extern fn`.
    fn is_extern_fn(&self, name: &str) -> bool {
        self.extern_fns.contains(name)
            && self.symbols.lookup(name).is_some_and(|s| s.kind == SymbolKind::Function)
    }

    /// Whether `expr` is known, where it stands, to be a function that C can
    /// call directly: one that carries no captured values. Called after the
    /// expression has been checked.
    fn is_plain_function_expr(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Identifier(name, _) => match self.symbols.lookup(name) {
                Some(sym) if sym.kind == SymbolKind::Function => true,
                Some(_) => self.symbols.is_plain_fn(name),
                None => false,
            },
            Expr::Action(_, _, _, _, span) => matches!(
                self.resolutions.get(&SiteKey::new(SiteKind::Action, *span)),
                Some(Resolution::Captures(names)) if names.is_empty()
            ),
            Expr::Call(callee, _, _) => matches!(callee.as_ref(), Expr::Identifier(name, _) if self.is_extern_fn(name)),
            _ => false,
        }
    }

    /// C calls a function through a bare code address, so a function handed
    /// to an `extern fn` must carry no captured values, and the compiler must
    /// be able to see that where the call is written.
    fn check_functions_given_to_c(&mut self, extern_name: &str, callee: &ResolvedType, args: &[Expr]) {
        let params = match callee {
            ResolvedType::Function { params, .. } => params.clone(),
            _ => return,
        };
        for (arg, param) in args.iter().zip(params.iter()) {
            if !matches!(self.resolve_type(param), ResolvedType::Function { .. }) {
                continue;
            }
            if self.is_plain_function_expr(arg) {
                continue;
            }
            let (message, hint) = match arg {
                Expr::Action(_, _, _, _, span) => {
                    let names = match self.resolutions.get(&SiteKey::new(SiteKind::Action, *span)) {
                        Some(Resolution::Captures(names)) => names.clone(),
                        _ => Vec::new(),
                    };
                    let list: Vec<String> = names.iter().map(|n| format!("'{}'", n)).collect();
                    (
                        format!(
                            "this action uses {} from the function around it and cannot be passed to extern fn '{}'",
                            list.join(", "), extern_name
                        ),
                        "C can only call an action that uses nothing from around it".to_string(),
                    )
                }
                Expr::Identifier(name, _) => (
                    format!(
                        "'{}' may hold an action that uses variables from around it and cannot be passed to extern fn '{}'",
                        name, extern_name
                    ),
                    "pass a named function, or an action that uses nothing from around it".to_string(),
                ),
                _ => (
                    format!(
                        "this value may hold an action that uses variables from around it and cannot be passed to extern fn '{}'",
                        extern_name
                    ),
                    "pass a named function, or an action that uses nothing from around it".to_string(),
                ),
            };
            self.errors.push(TypeError::new(message, &arg.span()).with_hint(hint));
        }
    }

    /// Check call arguments against parameter types.
    fn check_args(&mut self, params: &[ResolvedType], args: &[Expr], span: &Span) {
        if args.len() != params.len() {
            self.errors.push(TypeError::new(
                format!("expected {} arguments, found {}", params.len(), args.len()),
                span,
            ));
            for arg in args {
                self.infer_expr_type(arg);
            }
            return;
        }
        for (i, (arg, param)) in args.iter().zip(params.iter()).enumerate() {
            let arg_ty = self.infer_expecting(arg, Some(param));
            if !param.is_assignable_from(&arg_ty) {
                self.errors.push(TypeError::new(
                    format!(
                        "argument {} type mismatch: expected '{}', found '{}'",
                        i + 1,
                        param.display_name(),
                        arg_ty.display_name()
                    ),
                    span,
                ));
            }
        }
    }

    /// Whether `name` is a runtime built-in that no user declaration shadows.
    fn is_builtin(&self, name: &str) -> bool {
        self.builtins.contains(name) && self.symbols.lookup(name).is_none()
    }

    /// Type check the entire AST. See `check_and_lower` for the lowered result.
    pub fn check_program(&mut self, ast: &Ast) -> Result<(), Vec<TypeError>> {
        self.check_and_lower(ast).map(|_| ())
    }

    /// Type check the whole program and return the lowered AST: method calls
    /// resolved to `Expr::MethodCall`, static calls to their mangled function,
    /// and every `let` carrying its type.
    pub fn check_and_lower(&mut self, ast: &Ast) -> Result<Ast, Vec<TypeError>> {
        // Reference types and throwing functions first, so that field, `weak`
        // and call checks can refer to declarations later in the file.
        for decl in &ast.declarations {
            match decl {
                Decl::Struct(s) if s.is_ref => { self.ref_types.insert(s.name.clone()); }
                Decl::Layer(l) => { self.ref_types.insert(l.name.clone()); }
                Decl::Function(f) if f.throws => { self.throwing_fns.insert(f.name.clone()); }
                _ => {}
            }
        }
        // The `Error` protocol is intrinsic: every program can throw and
        // catch it without importing the prelude.
        if !ast.declarations.iter().any(|d| matches!(d, Decl::Protocol(p) if p.name == "Error")) {
            self.register_protocol(&ProtocolDecl {
                name: "Error".to_string(),
                methods: Vec::new(),
                is_pub: true,
                span: Span::default(),
            });
        }

        // Pass 0: set generic declarations aside; they are checked per instance.
        for decl in &ast.declarations {
            let duplicate = match decl {
                Decl::Struct(s) if !s.type_params.is_empty() => {
                    self.templates.structs.insert(s.name.clone(), s.clone()).map(|_| ("struct", s.name.clone(), s.span))
                }
                Decl::Variant(v) if !v.type_params.is_empty() => {
                    for case in &v.cases {
                        let owners = self.templates.case_index.entry(case.name.clone()).or_default();
                        if !owners.contains(&v.name) {
                            owners.push(v.name.clone());
                        }
                    }
                    self.templates.variants.insert(v.name.clone(), v.clone()).map(|_| ("variant", v.name.clone(), v.span))
                }
                Decl::Function(f) if !f.type_params.is_empty() => {
                    self.templates.fns.insert(f.name.clone(), f.clone()).map(|_| ("function", f.name.clone(), f.span))
                }
                _ => None,
            };
            if let Some((what, name, span)) = duplicate {
                self.errors.push(TypeError::new(format!("generic {} '{}' is declared twice", what, name), &span));
            }
        }
        for decl in &ast.declarations {
            if let Decl::Extension(ext) = decl {
                if !ext.type_params.is_empty() {
                    let declared = self.template_type_params(&ext.target);
                    if declared.is_empty() {
                        self.errors.push(TypeError::new(
                            format!("extension of '{}' declares type parameters, but '{}' is not a generic type", ext.target, ext.target),
                            &ext.span,
                        ));
                        continue;
                    }
                    let declared_names: Vec<&str> = declared.iter().map(|p| p.name.as_str()).collect();
                    let ext_names: Vec<&str> = ext.type_params.iter().map(|p| p.name.as_str()).collect();
                    if declared_names != ext_names {
                        self.errors.push(TypeError::new(
                            format!(
                                "extension of '{}' must name its type parameters as declared: <{}>",
                                ext.target, declared_names.join(", ")
                            ),
                            &ext.span,
                        ));
                        continue;
                    }
                    self.templates.extensions.entry(ext.target.clone()).or_default().extend(ext.methods.iter().cloned());
                    self.templates.conformances.entry(ext.target.clone()).or_default().extend(ext.protocols.iter().cloned());
                }
            }
        }

        // Pass 1a: nominal types, so that methods, extensions and signatures
        // declared earlier in the file can refer to types declared later.
        // Protocols first: a protocol name is not a type anywhere else.
        for decl in &ast.declarations {
            if let Decl::Protocol(p) = decl {
                self.current_file = p.span.file;
                self.own(&p.name, p.span.file, p.is_pub);
                self.register_protocol(p);
            }
        }
        for decl in &ast.declarations {
            let (name, file, is_pub) = match decl {
                Decl::Struct(s) => (&s.name, s.span.file, s.is_pub),
                Decl::Variant(v) => (&v.name, v.span.file, v.is_pub),
                Decl::Layer(l) => (&l.name, l.span.file, l.is_pub),
                Decl::Panel(p) => (&p.name, p.span.file, p.is_pub),
                Decl::Typealias(t) => (&t.name, t.span.file, t.is_pub),
                Decl::Function(f) => (&f.name, f.span.file, f.is_pub),
                Decl::Extern(e) => (&e.name, e.span.file, true),
                Decl::Const(c) => (&c.name, c.span.file, c.is_pub),
                Decl::GlobalVar(g) => (&g.name, g.span.file, false),
                _ => continue,
            };
            self.own(name, file, is_pub);
        }
        for decl in &ast.declarations {
            self.current_file = Self::decl_file(decl);
            match decl {
                Decl::Protocol(_) => {}
                Decl::Struct(s) if !s.type_params.is_empty() => {}
                Decl::Variant(v) if !v.type_params.is_empty() => {}
                Decl::Struct(s) => self.register_struct(s),
                Decl::Variant(v) => self.register_variant(v),
                Decl::Layer(l) => self.register_layer(l),
                Decl::Panel(p) => self.register_panel(p),
                Decl::Typealias(t) => {
                    let resolved = self.resolve_parser_type(&t.target, &t.span);
                    self.type_aliases.insert(t.name.clone(), resolved.clone());
                    let _ = self.symbols.define(Symbol {
                        name: t.name.clone(),
                        ty: resolved,
                        mutable: false,
                        kind: SymbolKind::Struct,
                    });
                }
                _ => {}
            }
        }

        // Pass 1b: functions, methods, constants and globals.
        self.resolutions.clear();
        for decl in &ast.declarations {
            self.current_file = Self::decl_file(decl);
            match decl {
                Decl::Function(f) if !f.type_params.is_empty() => {}
                Decl::Struct(s) if !s.type_params.is_empty() => {}
                Decl::Extension(ext) if !ext.type_params.is_empty() => {}
                Decl::Function(f) => self.register_function(f),
                Decl::Extern(e) => self.register_extern(e),
                Decl::Struct(s) => {
                    for method in &s.methods {
                        self.register_method(&s.name, method);
                    }
                }
                Decl::Extension(ext) => {
                    if !self.type_kinds.contains_key(&ext.target) {
                        let hint = if self.templates.structs.contains_key(&ext.target) || self.templates.variants.contains_key(&ext.target) {
                            Some(format!("'{}' is generic; write 'extension {}<{}>'", ext.target,
                                ext.target, self.template_type_params(&ext.target).iter().map(|p| p.name.clone()).collect::<Vec<_>>().join(", ")))
                        } else {
                            None
                        };
                        let err = TypeError::new(format!("extension of undefined type '{}'", ext.target), &ext.span);
                        self.errors.push(match hint { Some(h) => err.with_hint(h), None => err });
                    }
                    for method in &ext.methods {
                        self.register_method(&ext.target, method);
                    }
                }
                Decl::Layer(l) => {
                    for method in &l.methods {
                        self.register_method(&l.name, method);
                    }
                }
                Decl::Panel(p) => {
                    for method in &p.methods {
                        self.register_method(&p.name, method);
                    }
                }
                Decl::Const(c) => {
                    let declared = c.ty.as_ref().map(|t| self.resolve_parser_type(t, &c.span));
                    let inferred = self.infer_expecting(&c.value, declared.as_ref());
                    let ty = match declared {
                        Some(decl_ty) => {
                            if !decl_ty.is_assignable_from(&inferred) {
                                self.errors.push(TypeError::new(
                                    format!(
                                        "const '{}' expects '{}', found '{}'",
                                        c.name,
                                        decl_ty.display_name(),
                                        inferred.display_name()
                                    ),
                                    &c.span,
                                ));
                            }
                            decl_ty
                        }
                        None => inferred,
                    };
                    let _ = self.symbols.define(Symbol {
                        name: c.name.clone(),
                        ty,
                        mutable: false,
                        kind: SymbolKind::Variable,
                    });
                }
                Decl::GlobalVar(g) => {
                    let declared_type = g.ty.as_ref()
                        .map(|t| self.resolve_parser_type(t, &g.span));
                    let inferred_type = g.init.as_ref().map(|e| self.infer_expecting(e, declared_type.as_ref()));
                    let final_type = declared_type
                        .or(inferred_type)
                        .unwrap_or(ResolvedType::Unknown);
                    let _ = self.symbols.define(Symbol {
                        name: g.name.clone(),
                        ty: final_type,
                        mutable: g.mutable,
                        kind: SymbolKind::Variable,
                    });
                }
                Decl::Import(_) | Decl::Variant(_) | Decl::Protocol(_) | Decl::Typealias(_) => {}
            }
        }
        let global_resolutions = std::mem::take(&mut self.resolutions);
        self.current_file = 0;

        // Pass 1c: protocol conformance, once every method of every type is known.
        for decl in &ast.declarations {
            if let Decl::Extension(ext) = decl {
                self.current_file = ext.span.file;
                if ext.type_params.is_empty() && self.type_kinds.contains_key(&ext.target) {
                    for protocol in &ext.protocols {
                        self.check_conformance(&ext.target, protocol, &ext.span);
                    }
                }
            }
        }

        // Pass 2: check and lower every body. Generic declarations are left
        // out; their instances are appended afterwards.
        let mut lowered: Vec<Decl> = Vec::with_capacity(ast.declarations.len());
        for decl in &ast.declarations {
            let out = match decl {
                Decl::Function(f) if !f.type_params.is_empty() => continue,
                Decl::Struct(s) if !s.type_params.is_empty() => continue,
                Decl::Variant(v) if !v.type_params.is_empty() => continue,
                Decl::Extension(ext) if !ext.type_params.is_empty() => continue,
                Decl::Function(f) => Decl::Function(self.check_function(f)),
                Decl::Struct(s) => Decl::Struct(StructDecl {
                    methods: s.methods.iter().map(|m| self.check_method(&s.name, m)).collect(),
                    ..s.clone()
                }),
                Decl::Extension(ext) => Decl::Extension(ExtensionDecl {
                    methods: ext.methods.iter().map(|m| self.check_method(&ext.target, m)).collect(),
                    ..ext.clone()
                }),
                Decl::Layer(l) => Decl::Layer(LayerDecl {
                    methods: l.methods.iter().map(|m| self.check_method(&l.name, m)).collect(),
                    ..l.clone()
                }),
                Decl::Panel(p) => Decl::Panel(PanelDecl {
                    methods: p.methods.iter().map(|m| self.check_method(&p.name, m)).collect(),
                    ..p.clone()
                }),
                Decl::Const(c) => Decl::Const(ConstDecl {
                    value: Lowerer::new(&global_resolutions).expr(&c.value),
                    ..c.clone()
                }),
                Decl::GlobalVar(g) => Decl::GlobalVar(Lowerer::new(&global_resolutions).let_stmt(g)),
                other => other.clone(),
            };
            lowered.push(out);
        }

        // Signatures of the remaining declarations: name applied generic types
        // by their instances so codegen only sees concrete type names.
        let empty = Resolutions::new();
        let normalize = Lowerer::new(&empty);
        for decl in lowered.iter_mut() {
            match decl {
                Decl::Struct(s) => s.fields = normalize.fields(&s.fields),
                Decl::Variant(v) => {
                    for case in v.cases.iter_mut() {
                        case.fields = normalize.fields(&case.fields);
                    }
                }
                Decl::Layer(l) => l.fields = normalize.fields(&l.fields),
                Decl::Extern(e) => {
                    e.params = e.params.iter().map(|p| crate::parser::Param { name: p.name.clone(), ty: normalize.ty(&p.ty), span: p.span }).collect();
                    e.return_type = e.return_type.as_ref().map(|t| normalize.ty(t));
                }
                Decl::Const(c) => c.ty = c.ty.as_ref().map(|t| normalize.ty(t)),
                Decl::Typealias(t) => t.target = normalize.ty(&t.target),
                Decl::Protocol(p) => {
                    for m in p.methods.iter_mut() {
                        m.params = m.params.iter().map(|p| crate::parser::Param { name: p.name.clone(), ty: normalize.ty(&p.ty), span: p.span }).collect();
                        m.return_type = m.return_type.as_ref().map(|t| normalize.ty(t));
                    }
                }
                _ => {}
            }
        }

        // Instances created on the way, and the instances their bodies create.
        self.drain_pending_bodies();
        for name in std::mem::take(&mut self.instance_order) {
            if let Some(s) = self.instance_structs.remove(&name) {
                lowered.push(Decl::Struct(s));
            }
            if let Some(v) = self.instance_variants.remove(&name) {
                lowered.push(Decl::Variant(v));
            }
            if let Some(f) = self.instance_fns.remove(&name) {
                lowered.push(Decl::Function(f));
            }
            if let Some(e) = self.instance_extensions.remove(&name) {
                lowered.push(Decl::Extension(e));
            }
        }

        if self.errors.is_empty() {
            Ok(Ast { declarations: lowered })
        } else {
            Err(self.errors.clone())
        }
    }

    /// File a declaration was parsed from.
    fn decl_file(decl: &Decl) -> u32 {
        match decl {
            Decl::Function(f) => f.span.file,
            Decl::Struct(s) => s.span.file,
            Decl::Import(i) => i.span.file,
            Decl::Extern(e) => e.span.file,
            Decl::Variant(v) => v.span.file,
            Decl::Protocol(p) => p.span.file,
            Decl::Extension(e) => e.span.file,
            Decl::Layer(l) => l.span.file,
            Decl::Panel(p) => p.span.file,
            Decl::Const(c) => c.span.file,
            Decl::Typealias(t) => t.span.file,
            Decl::GlobalVar(g) => g.span.file,
        }
    }

    fn register_nominal(&mut self, name: &str, kind: TypeKind, fields: HashMap<String, ResolvedType>, span: &Span) {
        if let Some(existing) = self.type_kinds.get(name) {
            self.errors.push(TypeError::new(
                format!("{} '{}' conflicts with the {} of the same name", kind.keyword(), name, existing.keyword()),
                span,
            ));
            return;
        }
        self.type_kinds.insert(name.to_string(), kind);
        let is_ref = self.ref_types.contains(name);
        if let Err(e) = self.symbols.define_struct(StructInfo { name: name.to_string(), fields, is_ref }) {
            self.errors.push(TypeError::new(e, span));
        }
    }

    fn register_variant(&mut self, v: &VariantDecl) {
        self.register_variant_inner(v, false);
    }

    /// Register a variant. Instances of generic variants are reached through
    /// their template, so they stay out of the bare case index.
    fn register_variant_inner(&mut self, v: &VariantDecl, is_instance: bool) {
        self.register_nominal(&v.name, TypeKind::Variant, HashMap::new(), &v.span);
        let mut cases = Vec::new();
        for case in &v.cases {
            if cases.iter().any(|c: &CaseInfo| c.name == case.name) {
                self.errors.push(TypeError::new(
                    format!("case '{}' is declared twice in variant '{}'", case.name, v.name),
                    &case.span,
                ));
                continue;
            }
            let fields = case.fields.iter().map(|f| (f.name.clone(), self.resolve_parser_type(&f.ty, &f.span))).collect();
            cases.push(CaseInfo { name: case.name.clone(), fields });
            if !is_instance {
                let owners = self.case_index.entry(case.name.clone()).or_default();
                if !owners.contains(&v.name) {
                    owners.push(v.name.clone());
                }
            }
        }
        self.variants.insert(v.name.clone(), VariantInfo { name: v.name.clone(), cases });
        let _ = self.symbols.define(Symbol {
            name: v.name.clone(),
            ty: ResolvedType::Struct(v.name.clone()),
            mutable: false,
            kind: SymbolKind::Struct,
        });
        // Register each case as a constructor function
        for case in &v.cases {
            let case_symbol_name = format!("{}_{}", v.name, case.name);
            if case.fields.is_empty() {
                let _ = self.symbols.define(Symbol {
                    name: case_symbol_name,
                    ty: ResolvedType::Struct(v.name.clone()),
                    mutable: false,
                    kind: SymbolKind::Variable,
                });
            } else {
                let param_types: Vec<ResolvedType> = case.fields.iter()
                    .map(|f| self.resolve_parser_type(&f.ty, &f.span))
                    .collect();
                let _ = self.symbols.define(Symbol {
                    name: case_symbol_name,
                    ty: ResolvedType::Function {
                        params: param_types,
                        ret: Box::new(ResolvedType::Struct(v.name.clone())),
                    },
                    mutable: false,
                    kind: SymbolKind::Function,
                });
            }
        }
    }

    fn register_protocol(&mut self, p: &ProtocolDecl) {
        self.register_nominal(&p.name, TypeKind::Protocol, HashMap::new(), &p.span);
        let methods = p.methods.iter().map(|m| MethodInfo {
            name: m.name.clone(),
            params: m.params.iter().map(|param| self.resolve_parser_type(&param.ty, &param.span)).collect(),
            ret: m.return_type.as_ref().map(|t| self.resolve_parser_type(t, &m.span)).unwrap_or(ResolvedType::Void),
            is_mut: m.is_mut,
            is_static: m.is_static,
            span: m.span,
        }).collect();
        self.protocols.insert(p.name.clone(), ProtocolInfo { name: p.name.clone(), methods });
        let _ = self.symbols.define(Symbol {
            name: p.name.clone(),
            ty: ResolvedType::Struct(p.name.clone()),
            mutable: false,
            kind: SymbolKind::Struct,
        });
    }

    fn register_layer(&mut self, l: &LayerDecl) {
        let fields = l.fields.iter()
            .map(|f| (f.name.clone(), self.resolve_parser_type(&f.ty, &f.span)))
            .collect();
        self.register_nominal(&l.name, TypeKind::Layer, fields, &l.span);
        for f in &l.fields {
            let Some(default) = &f.default else { continue };
            let field_ty = self.resolve_parser_type(&f.ty, &f.span);
            let value_ty = self.infer_expecting(default, Some(&field_ty));
            if !field_ty.is_assignable_from(&value_ty) {
                self.errors.push(TypeError::new(
                    format!(
                        "the default of field '{}' is '{}', but the field is '{}'",
                        f.name,
                        value_ty.display_name(),
                        field_ty.display_name()
                    ),
                    &default.span(),
                ));
            }
        }
        // `body` describes the user interface from the layer's state. It
        // runs again after every change, so it must not make one itself.
        for m in &l.methods {
            if m.name == "body" && m.is_mut && l.fields.iter().any(|f| f.is_bind) {
                self.errors.push(TypeError::new(
                    format!("'body' of layer '{}' cannot be a 'mut fn': it must not change the layer", l.name),
                    &m.span,
                ).with_hint("change '@Bind' fields in an action or in another method".to_string()));
            }
        }
        let _ = self.symbols.define(Symbol {
            name: l.name.clone(),
            ty: ResolvedType::Struct(l.name.clone()),
            mutable: false,
            kind: SymbolKind::Struct,
        });
    }

    fn register_panel(&mut self, p: &PanelDecl) {
        self.register_nominal(&p.name, TypeKind::Panel, HashMap::new(), &p.span);
    }

    /// Record a method of `type_name`. The C symbol is `TypeName_method`.
    fn register_method(&mut self, type_name: &str, f: &FnDecl) {
        self.method_owners.entry((type_name.to_string(), f.name.clone())).or_insert((f.span.file, f.is_pub));
        let info = MethodInfo {
            name: f.name.clone(),
            params: f.params.iter().map(|p| self.resolve_parser_type(&p.ty, &p.span)).collect(),
            ret: f.return_type.as_ref().map(|t| self.resolve_parser_type(t, &f.span)).unwrap_or(ResolvedType::Void),
            is_mut: f.is_mut,
            is_static: f.is_static,
            span: f.span,
        };
        let table = self.methods.entry(type_name.to_string()).or_default();
        if table.contains_key(&f.name) {
            self.errors.push(TypeError::new(
                format!("method '{}' is already defined for type '{}'", f.name, type_name),
                &f.span,
            ));
            return;
        }
        table.insert(f.name.clone(), info);
    }

    /// Look up a method of a nominal type.
    fn lookup_method(&self, type_name: &str, method: &str) -> Option<&MethodInfo> {
        self.methods.get(type_name).and_then(|t| t.get(method))
    }

    /// C symbol of a method.
    pub fn mangle_method(type_name: &str, method: &str) -> String {
        format!("{}_{}", type_name, method)
    }

    fn register_struct(&mut self, s: &StructDecl) {
        let mut fields = std::collections::HashMap::new();
        for field in &s.fields {
            let mut ty = self.resolve_parser_type(&field.ty, &field.span);
            if field.is_weak {
                if !self.is_reference_type(&ty) {
                    self.errors.push(TypeError::new(
                        format!(
                            "weak field '{}' requires a reference type; '{}' is a value type",
                            field.name,
                            ty.display_name()
                        ),
                        &field.span,
                    ));
                }
                if !s.is_ref {
                    self.errors.push(TypeError::new(
                        format!("weak field '{}' is only allowed in a 'ref struct'", field.name),
                        &field.span,
                    ));
                }
                // A weak slot reads as an optional: the target may be gone.
                if !matches!(ty, ResolvedType::Optional(_)) {
                    ty = ResolvedType::Optional(Box::new(ty));
                }
            }
            fields.insert(field.name.clone(), ty);
        }

        self.register_nominal(&s.name, TypeKind::Struct, fields, &s.span);
    }

    fn register_function(&mut self, f: &FnDecl) {
        let params: Vec<ResolvedType> = f.params
            .iter()
            .map(|p| self.resolve_parser_type(&p.ty, &p.span))
            .collect();

        let ret = f.return_type
            .as_ref()
            .map(|t| self.resolve_parser_type(t, &f.span))
            .unwrap_or(ResolvedType::Void);

        let fn_type = ResolvedType::Function {
            params,
            ret: Box::new(ret),
        };

        if let Err(e) = self.symbols.define_function(f.name.clone(), fn_type.clone()) {
            self.errors.push(TypeError::new(e, &f.span));
        }

        // Also add to symbol table for lookup
        let _ = self.symbols.define(Symbol {
            name: f.name.clone(),
            ty: fn_type,
            mutable: false,
            kind: SymbolKind::Function,
        });
    }

    fn register_function_named(&mut self, name: &str, f: &FnDecl) {
        let params: Vec<ResolvedType> = f.params
            .iter()
            .map(|p| self.resolve_parser_type(&p.ty, &p.span))
            .collect();

        let ret = f.return_type
            .as_ref()
            .map(|t| self.resolve_parser_type(t, &f.span))
            .unwrap_or(ResolvedType::Void);

        let fn_type = ResolvedType::Function {
            params,
            ret: Box::new(ret),
        };

        let _ = self.symbols.define_function(name.to_string(), fn_type.clone());
        let _ = self.symbols.define(Symbol {
            name: name.to_string(),
            ty: fn_type,
            mutable: false,
            kind: SymbolKind::Function,
        });
    }

    fn register_extern(&mut self, e: &ExternDecl) {
        let params: Vec<ResolvedType> = e.params
            .iter()
            .map(|p| self.resolve_parser_type(&p.ty, &p.span))
            .collect();

        let ret = e.return_type
            .as_ref()
            .map(|t| self.resolve_parser_type(t, &e.span))
            .unwrap_or(ResolvedType::Void);

        // A function handed to C is called with the C calling convention
        // and C types. Strings, arrays and structs are different objects on
        // the REOX side, so a callback may only use numbers and bool.
        for ty in params.iter().chain(std::iter::once(&ret)) {
            let resolved = self.resolve_type(ty);
            if let ResolvedType::Optional(inner) = &resolved {
                if matches!(self.resolve_type(inner), ResolvedType::Function { .. }) {
                    self.errors.push(TypeError::new(
                        format!("optional function type '{}' cannot be used in the signature of extern fn '{}'", ty.display_name(), e.name),
                        &e.span,
                    ).with_hint("C takes a function that is always there; declare the parameter without '?'".to_string()));
                }
            }
            if let ResolvedType::Function { .. } = &resolved {
                if !self.is_c_plain_function(&resolved) {
                    self.errors.push(TypeError::new(
                        format!("function type '{}' cannot be used in the signature of extern fn '{}'", ty.display_name(), e.name),
                        &e.span,
                    ).with_hint("a function passed to C may only take and return numbers and bool".to_string()));
                }
            }
        }
        self.extern_fns.insert(e.name.clone());

        let fn_type = ResolvedType::Function {
            params,
            ret: Box::new(ret),
        };

        if let Err(e_msg) = self.symbols.define_function(e.name.clone(), fn_type.clone()) {
            self.errors.push(TypeError::new(e_msg, &e.span));
        }

        let _ = self.symbols.define(Symbol {
            name: e.name.clone(),
            ty: fn_type,
            mutable: false,
            kind: SymbolKind::Function,
        });
    }

    /// Check a free function body and return it lowered.
    fn check_function(&mut self, f: &FnDecl) -> FnDecl {
        self.check_body(f, None)
    }

    /// Check a method body with `self` bound to `type_name` and return it lowered.
    fn check_method(&mut self, type_name: &str, f: &FnDecl) -> FnDecl {
        if f.is_static {
            self.check_body(f, None)
        } else {
            let ctx = SelfContext { type_name: type_name.to_string(), is_mut: f.is_mut, method: f.name.clone() };
            self.check_body(f, Some(ctx))
        }
    }

    fn check_body(&mut self, f: &FnDecl, self_ctx: Option<SelfContext>) -> FnDecl {
        self.resolutions.clear();
        let saved_file = std::mem::replace(&mut self.current_file, f.span.file);
        let saved_self = std::mem::replace(&mut self.current_self, self_ctx);
        self.symbols.push_scope();

        if let Some(ctx) = &self.current_self {
            let _ = self.symbols.define(Symbol {
                name: "self".to_string(),
                ty: ResolvedType::Struct(ctx.type_name.clone()),
                mutable: ctx.is_mut,
                kind: SymbolKind::Parameter,
            });
        }

        // Add parameters to scope
        for param in &f.params {
            let ty = self.resolve_parser_type(&param.ty, &param.span);
            let _ = self.symbols.define(Symbol {
                name: param.name.clone(),
                ty,
                mutable: false,
                kind: SymbolKind::Parameter,
            });
        }

        // Set expected return type
        self.current_return_type = f.return_type
            .as_ref()
            .map(|t| self.resolve_parser_type(t, &f.span));
        let saved_throws = std::mem::replace(&mut self.current_fn_throws, f.throws);
        let saved_name = std::mem::replace(&mut self.current_fn_name, f.name.clone());
        if f.throws && f.name == "main" && self_ctx_is_none(&self.current_self) {
            self.errors.push(TypeError::new(
                "'main' cannot be declared 'throws'; catch errors with try/catch inside it",
                &f.span,
            ));
        }

        // Check function body
        self.check_block(&f.body);

        self.current_return_type = None;
        self.current_fn_throws = saved_throws;
        self.current_fn_name = saved_name;
        self.symbols.pop_scope();
        self.current_self = saved_self;
        self.current_file = saved_file;

        let table = std::mem::take(&mut self.resolutions);
        Lowerer::new(&table).fn_decl(f)
    }

    fn check_block(&mut self, block: &Block) {
        for stmt in &block.statements {
            self.check_statement(stmt);
        }
    }

    fn check_statement(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let(l) => self.check_let(l),
            Stmt::Return(r) => self.check_return(r),
            Stmt::If(i) => self.check_if(i),
            Stmt::While(w) => self.check_while(w),
            Stmt::For(f) => self.check_for(f),
            Stmt::Expr(e) => { self.infer_expr_type(e); }
            Stmt::Block(b) => {
                self.symbols.push_scope();
                self.check_block(b);
                self.symbols.pop_scope();
            }
            Stmt::Break(_) | Stmt::Continue(_) => {}
            // Swift/C++ style statements
            Stmt::Guard(g) => {
                let cond_type = self.infer_expr_type(&g.condition);
                if cond_type != ResolvedType::Bool {
                    self.errors.push(TypeError::new(format!("guard condition must be bool, found '{}'", cond_type.display_name()), &g.span));
                }
                self.symbols.push_scope();
                self.check_block(&g.else_block);
                self.symbols.pop_scope();
            }
            Stmt::Defer(d) => {
                self.symbols.push_scope();
                self.check_block(&d.body);
                self.symbols.pop_scope();
            }
            Stmt::TryCatch(t) => {
                self.symbols.push_scope();
                self.try_depth += 1;
                self.check_block(&t.try_block);
                self.try_depth -= 1;
                self.symbols.pop_scope();

                // The caught value is the `Error` existential unless the
                // catch names a concrete error type.
                let caught_ty = match &t.catch_type {
                    Some(ty) => {
                        let resolved = self.resolve_parser_type(ty, &t.span);
                        let resolved = self.resolve_type(&resolved);
                        if !self.conforms_to_error(&resolved) {
                            self.errors.push(TypeError::new(
                                format!(
                                    "catch pattern type '{}' is not a 'ref struct' conforming to protocol Error",
                                    resolved.display_name()
                                ),
                                &t.span,
                            ));
                        }
                        resolved
                    }
                    None => ResolvedType::Struct("Error".to_string()),
                };
                self.symbols.push_scope();
                if let Some(var) = &t.catch_var {
                    let _ = self.symbols.define(Symbol {
                        name: var.clone(),
                        ty: caught_ty,
                        mutable: false,
                        kind: SymbolKind::Variable,
                    });
                }
                self.check_block(&t.catch_block);
                self.symbols.pop_scope();
            }
            Stmt::Throw(t) => {
                let value_ty = self.infer_expr_type(&t.value);
                if !self.conforms_to_error(&value_ty) {
                    self.errors.push(TypeError::new(
                        format!(
                            "thrown value of type '{}' does not conform to protocol Error; throw a 'ref struct' declared with 'extension {}: Error {{ }}'",
                            value_ty.display_name(),
                            value_ty.display_name()
                        ),
                        &t.span,
                    ));
                }
                if !self.current_fn_throws && self.try_depth == 0 {
                    self.errors.push(TypeError::new(
                        format!(
                            "'throw' in function '{}' which is not declared 'throws' and is outside any try block",
                            self.current_fn_name
                        ),
                        &t.span,
                    ));
                }
            }
        }
    }

    fn resolve_type(&self, ty: &ResolvedType) -> ResolvedType {
        self.resolve_type_bounded(ty, 0)
    }

    /// Follow type aliases. A cycle such as `typealias A = B; typealias B = A;`
    /// resolves to `Error` instead of recursing forever.
    fn resolve_type_bounded(&self, ty: &ResolvedType, followed: usize) -> ResolvedType {
        if followed > MAX_ALIAS_CHAIN {
            return ResolvedType::Error;
        }
        match ty {
            ResolvedType::Struct(name) => {
                if let Some(resolved) = self.type_aliases.get(name) {
                    self.resolve_type_bounded(resolved, followed + 1)
                } else {
                    ty.clone()
                }
            }
            ResolvedType::Optional(inner) => {
                ResolvedType::Optional(Box::new(self.resolve_type_bounded(inner, followed)))
            }
            ResolvedType::Array(inner) => {
                ResolvedType::Array(Box::new(self.resolve_type_bounded(inner, followed)))
            }
            _ => ty.clone(),
        }
    }

    fn check_let(&mut self, l: &LetStmt) {
        let declared_type = l.ty.as_ref()
            .map(|t| {
                let resolved = self.resolve_parser_type(t, &l.span);
                self.resolve_type(&resolved)
            });

        let inferred_type = l.init.as_ref().map(|e| self.infer_expecting(e, declared_type.as_ref()));

        let final_type = match (&declared_type, &inferred_type) {
            (Some(decl), Some(infer)) => {
                if !decl.is_assignable_from(infer) {
                    self.errors.push(TypeError::new(format!(
                            "type mismatch: expected '{}', found '{}'",
                            decl.display_name(),
                            infer.display_name()
                        ), &l.span));
                }
                decl.clone()
            }
            (Some(decl), None) => decl.clone(),
            (None, Some(infer)) => infer.clone(),
            (None, None) => {
                self.errors.push(TypeError::new("cannot infer type without initializer".to_string(), &l.span));
                ResolvedType::Error
            }
        };

        let mut final_type = final_type;
        if l.is_weak {
            if !self.is_reference_type(&final_type) {
                self.errors.push(TypeError::new(
                    format!(
                        "weak binding '{}' requires a reference type; '{}' is a value type",
                        l.name,
                        final_type.display_name()
                    ),
                    &l.span,
                ));
            }
            // A weak slot reads as an optional: the target may be gone.
            if !matches!(final_type, ResolvedType::Optional(_) | ResolvedType::Error) {
                final_type = ResolvedType::Optional(Box::new(final_type));
            }
        }

        if l.ty.is_none() {
            if let Some(ty) = final_type.to_parser_type() {
                self.record(SiteKind::Let, l.span, Resolution::LetType(ty));
            }
        }

        let plain_fn = !l.mutable && !l.is_weak
            && l.init.as_ref().is_some_and(|init| self.is_plain_function_expr(init));
        if let Err(e) = self.symbols.define(Symbol {
            name: l.name.clone(),
            ty: final_type,
            mutable: l.mutable,
            kind: SymbolKind::Variable,
        }) {
            self.errors.push(TypeError::new(e, &l.span));
        } else if plain_fn {
            self.symbols.mark_plain_fn(&l.name);
        }
    }

    fn check_return(&mut self, r: &ReturnStmt) {
        let expected = self.current_return_type.clone();
        let return_type = r.value.as_ref()
            .map(|e| self.infer_expecting(e, expected.as_ref()))
            .unwrap_or(ResolvedType::Void);

        if let Some(expected) = &self.current_return_type {
            if !expected.is_assignable_from(&return_type) {
                self.errors.push(TypeError::new(format!(
                        "return type mismatch: expected '{}', found '{}'",
                        expected.display_name(),
                        return_type.display_name()
                    ), &r.span));
            }
        }
    }

    fn check_if(&mut self, i: &IfStmt) {
        let cond_type = self.infer_expr_type(&i.condition);
        let mut bound: Option<(String, ResolvedType)> = None;
        if let Some(name) = &i.binding {
            // `if let x = expr`: expr must be an optional (or a nullable
            // reference); x gets the unwrapped type inside the then block.
            let unwrapped = match self.resolve_type(&cond_type) {
                ResolvedType::Optional(inner) => *inner,
                other if self.is_reference_type(&other) => other,
                ResolvedType::Error | ResolvedType::Unknown => ResolvedType::Unknown,
                other => {
                    self.errors.push(TypeError::new(format!(
                        "'if let' requires an optional or reference value, found '{}'",
                        other.display_name()
                    ), &i.span));
                    ResolvedType::Error
                }
            };
            bound = Some((name.clone(), unwrapped));
        } else if cond_type != ResolvedType::Bool {
            self.errors.push(TypeError::new(format!(
                    "if condition must be bool, found '{}'",
                    cond_type.display_name()
                ), &i.span));
        }

        self.symbols.push_scope();
        if let Some((name, ty)) = bound {
            let _ = self.symbols.define(Symbol { name, ty, mutable: false, kind: SymbolKind::Variable });
        }
        self.check_block(&i.then_block);
        self.symbols.pop_scope();

        if let Some(else_block) = &i.else_block {
            self.symbols.push_scope();
            self.check_block(else_block);
            self.symbols.pop_scope();
        }
    }

    fn check_while(&mut self, w: &WhileStmt) {
        let cond_type = self.infer_expr_type(&w.condition);
        if cond_type != ResolvedType::Bool {
            self.errors.push(TypeError::new(format!(
                    "while condition must be bool, found '{}'",
                    cond_type.display_name()
                ), &w.span));
        }

        self.symbols.push_scope();
        self.check_block(&w.body);
        self.symbols.pop_scope();
    }

    fn check_for(&mut self, f: &ForStmt) {
        let iter_type = self.infer_expr_type(&f.iterable);
        
        let elem_type = match iter_type {
            ResolvedType::Array(inner) => *inner,
            ResolvedType::Int => ResolvedType::Int, // For range-like iteration
            _ => {
                self.errors.push(TypeError::new(format!(
                        "cannot iterate over '{}'",
                        iter_type.display_name()
                    ), &f.span));
                ResolvedType::Error
            }
        };

        self.symbols.push_scope();
        let _ = self.symbols.define(Symbol {
            name: f.var.clone(),
            ty: elem_type,
            mutable: false,
            kind: SymbolKind::Variable,
        });
        self.check_block(&f.body);
        self.symbols.pop_scope();
    }

    /// Infer the type of an expression
    fn infer_expr_type(&mut self, expr: &Expr) -> ResolvedType {
        if self.expr_depth >= MAX_EXPR_DEPTH {
            self.errors.push(TypeError::new(
                format!("expression nested deeper than {} levels", MAX_EXPR_DEPTH),
                &expr.span(),
            ));
            return ResolvedType::Error;
        }
        self.expr_depth += 1;
        let expected = self.expected.take();
        let ty = self.infer_expr_type_inner(expr, expected.as_ref());
        self.expr_depth -= 1;
        ty
    }

    fn infer_expr_type_inner(&mut self, expr: &Expr, expected: Option<&ResolvedType>) -> ResolvedType {
        match expr {
            Expr::Literal(lit) => self.infer_literal_type(lit),
            Expr::Identifier(name, span) => {
                let as_callee = std::mem::take(&mut self.callee_position);
                if let Some((scope, sym)) = self.symbols.lookup_with_scope(name) {
                    let ty = sym.ty.clone();
                    let kind = sym.kind.clone();
                    self.check_visible(name, span);
                    if matches!(kind, SymbolKind::Variable | SymbolKind::Parameter) {
                        self.note_capture(name, scope);
                    }
                    if kind == SymbolKind::Function && !as_callee {
                        if let Some(err) = self.function_value_error(name, &ty) {
                            self.errors.push(TypeError::new(err, span));
                            return ResolvedType::Error;
                        }
                    }
                    ty
                } else if let Some((variant, case)) = self.resolve_bare_case(name, span) {
                    self.check_visible(&variant.name, span);
                    self.check_case_construction(&variant, &case, None, SiteKind::Ident, span)
                } else if self.case_index.contains_key(name) {
                    ResolvedType::Error // ambiguity already reported
                } else if let Some(template) = self.resolve_template_case(name, span) {
                    self.check_visible(&template, span);
                    self.check_generic_case(&template, name, None, expected, SiteKind::Ident, span)
                } else if self.templates.case_index.contains_key(name) {
                    ResolvedType::Error
                } else if self.templates.structs.contains_key(name) || self.templates.variants.contains_key(name) || self.templates.fns.contains_key(name) {
                    self.errors.push(TypeError::new(
                        format!("'{}' is generic and cannot be used as a value without instantiation", name),
                        span,
                    ));
                    ResolvedType::Error
                } else if let Some(field_ty) = self.implicit_self_field(name) {
                    // Inside a method a bare field name reads through `self`.
                    self.note_self_capture();
                    self.record(SiteKind::Ident, *span, Resolution::ImplicitSelf);
                    field_ty
                } else {
                    self.errors.push(TypeError::new(
                        format!("undefined variable '{}'", name),
                        span,
                    ));
                    ResolvedType::Error
                }
            }
            Expr::Typed(inner, _, _) => self.infer_expr_type(inner),
            Expr::Block(block, _) => {
                self.symbols.push_scope();
                let mut ty = ResolvedType::Void;
                for (i, stmt) in block.statements.iter().enumerate() {
                    match stmt {
                        Stmt::Expr(e) if i + 1 == block.statements.len() => ty = self.infer_expr_type(e),
                        other => self.check_statement(other),
                    }
                }
                self.symbols.pop_scope();
                ty
            }
            Expr::Binary(left, op, right, span) => {
                let left_ty = self.infer_expr_type(left);
                let right_ty = self.infer_expr_type(right);
                self.check_binary_op(&left_ty, op, &right_ty, span)
            }
            Expr::Unary(op, operand, span) => {
                let operand_ty = self.infer_expr_type(operand);
                self.check_unary_op(op, &operand_ty, span)
            }
            Expr::Call(callee, args, span) => {
                let under_try = std::mem::replace(&mut self.in_try_expr, false);
                if let Expr::Identifier(name, _) = callee.as_ref() {
                    let throws = self.throwing_fns.contains(name)
                        && self.symbols.lookup(name).is_some_and(|s| s.kind == SymbolKind::Function);
                    if throws && !under_try {
                        self.errors.push(TypeError::new(
                            format!("call to throwing function '{}' must be marked with 'try'", name),
                            span,
                        ));
                    }
                    if !throws && under_try {
                        self.errors.push(TypeError::new(
                            format!("'try' applied to a call of '{}', which does not throw", name),
                            span,
                        ));
                    }
                } else if under_try {
                    self.errors.push(TypeError::new("'try' must be applied directly to a call of a throwing function", span));
                }
                if let Expr::Identifier(name, ident_span) = callee.as_ref() {
                    if self.is_builtin(name) {
                        // Natives are variadic and dynamically typed; still check the arguments.
                        for arg in args {
                            self.infer_expr_type(arg);
                        }
                        return ResolvedType::Unknown;
                    }
                    if self.symbols.lookup(name).is_none() {
                        if let Some((variant, case)) = self.resolve_bare_case(name, ident_span) {
                            self.check_visible(&variant.name, ident_span);
                            return self.check_case_construction(&variant, &case, Some(args), SiteKind::Call, span);
                        }
                        if self.case_index.contains_key(name) {
                            return ResolvedType::Error;
                        }
                        if self.templates.fns.contains_key(name) {
                            self.check_visible(name, ident_span);
                            return self.check_generic_call(name, args, expected, span);
                        }
                        if let Some(template) = self.resolve_template_case(name, ident_span) {
                            self.check_visible(&template, ident_span);
                            return self.check_generic_case(&template, name, Some(args), expected, SiteKind::Call, span);
                        }
                        if self.templates.case_index.contains_key(name) {
                            return ResolvedType::Error;
                        }
                    }
                }
                if let Expr::Member(receiver, method, member_span) = callee.as_ref() {
                    if let Some(ty) = self.check_method_call(receiver, method, args, span, member_span) {
                        return ty;
                    }
                }
                self.callee_position = matches!(callee.as_ref(), Expr::Identifier(_, _));
                let callee_ty = self.infer_expr_type(callee);
                self.callee_position = false;
                let result = self.check_call(&callee_ty, args, span);
                if let Expr::Identifier(name, _) = callee.as_ref() {
                    if self.is_extern_fn(name) {
                        self.check_functions_given_to_c(name, &callee_ty, args);
                    }
                }
                result
            }
            Expr::Try(inner, span) => {
                if !self.current_fn_throws && self.try_depth == 0 {
                    self.errors.push(TypeError::new(
                        format!(
                            "'try' in function '{}' which is not declared 'throws' and is outside any try block",
                            self.current_fn_name
                        ),
                        span,
                    ));
                }
                if !matches!(inner.as_ref(), Expr::Call(_, _, _)) {
                    self.errors.push(TypeError::new("'try' must be applied directly to a call of a throwing function", span));
                    return self.infer_expr_type(inner);
                }
                self.in_try_expr = true;
                let ty = self.infer_expecting(inner, expected);
                self.in_try_expr = false;
                ty
            }
            Expr::MethodCall(receiver, type_name, method, args, span) => {
                // Already lowered (the checker ran twice); re-check against the method.
                self.infer_expr_type(receiver);
                if builtin_method(type_name, method).is_some() {
                    for arg in args {
                        self.infer_expr_type(arg);
                    }
                    return if method == "push" { ResolvedType::Void } else { ResolvedType::Int };
                }
                match self.lookup_method(type_name, method).cloned() {
                    Some(info) => {
                        self.check_args(&info.params, args, span);
                        info.ret
                    }
                    None => {
                        self.errors.push(TypeError::new(
                            format!("type '{}' has no method '{}'", type_name, method),
                            span,
                        ));
                        ResolvedType::Error
                    }
                }
            }
            Expr::SelfRef(span) => match &self.current_self {
                Some(ctx) => {
                    let ty = ResolvedType::Struct(ctx.type_name.clone());
                    self.note_self_capture();
                    ty
                }
                None => {
                    self.errors.push(TypeError::new(
                        "'self' is only available inside a method body",
                        span,
                    ));
                    ResolvedType::Error
                }
            },
            Expr::Member(obj, field, span) => {
                if let Expr::Identifier(type_name, _) = obj.as_ref() {
                    if let Some(module_file) = self.module_named(type_name) {
                        let module = type_name.clone();
                        return match self.resolve_module_item(module_file, &module, field, span) {
                            Some(item) => {
                                let item_expr = Expr::Identifier(item.clone(), *span);
                                let ty = self.infer_expecting(&item_expr, expected);
                                self.record(SiteKind::Member, *span, Resolution::Rename { mangled: item });
                                ty
                            }
                            None => ResolvedType::Error,
                        };
                    }
                    if self.symbols.lookup(type_name).is_none() && self.templates.variants.contains_key(type_name) {
                        self.check_visible(type_name, span);
                        return self.check_generic_case(type_name, field, None, expected, SiteKind::Member, span);
                    }
                    if self.is_type_name(type_name) {
                        self.check_visible(type_name, span);
                        if let Some(variant) = self.variants.get(type_name).cloned() {
                            if let Some(case) = variant.case(field).cloned() {
                                return self.check_case_construction(&variant, &case, None, SiteKind::Member, span);
                            }
                        }
                        let msg = match self.lookup_method(type_name, field) {
                            Some(info) if info.is_static => format!("'{}.{}' is a static method; call it with parentheses", type_name, field),
                            Some(_) => format!("'{}' is an instance method of '{}'; call it on a value", field, type_name),
                            None => format!("type '{}' has no static member '{}'", type_name, field),
                        };
                        self.errors.push(TypeError::new(msg, span));
                        return ResolvedType::Error;
                    }
                }
                let obj_ty = self.infer_expr_type(obj);
                let builtin_kind = match self.resolve_type(&obj_ty) {
                    ResolvedType::Array(_) => Some(BUILTIN_ARRAY),
                    ResolvedType::String => Some(BUILTIN_STRING),
                    ResolvedType::Map(_, _) => Some(BUILTIN_MAP),
                    _ => None,
                };
                if let Some(kind) = builtin_kind {
                    if builtin_method(kind, field).is_some() {
                        self.errors.push(TypeError::new(
                            format!("'{}' is a method of '{}'; call it with parentheses", field, obj_ty.display_name()),
                            span,
                        ));
                        return ResolvedType::Error;
                    }
                }
                if let ResolvedType::Struct(name) = &obj_ty {
                    let has_field = self.symbols.lookup_struct(name).map(|s| s.fields.contains_key(field)).unwrap_or(false);
                    if !has_field && self.lookup_method(name, field).is_some() {
                        self.errors.push(TypeError::new(
                            format!("'{}' is a method of '{}'; call it with parentheses", field, name),
                            span,
                        ));
                        return ResolvedType::Error;
                    }
                }
                self.check_member_access(&obj_ty, field, span)
            }
            Expr::Index(arr, idx, span) => {
                let arr_ty = self.infer_expr_type(arr);
                let idx_ty = self.infer_expr_type(idx);
                self.check_index(&arr_ty, &idx_ty, span)
            }
            Expr::Assign(target, value, span) => {
                let target_ty = self.infer_expr_type(target);
                let value_ty = self.infer_expecting(value, Some(&target_ty));
                self.check_assignable(target);
                if !target_ty.is_assignable_from(&value_ty) {
                    self.errors.push(TypeError::new(
                        format!(
                            "cannot assign '{}' to '{}'",
                            value_ty.display_name(),
                            target_ty.display_name()
                        ),
                        span,
                    ));
                }
                target_ty
            }
            Expr::StructLit(name, fields, span) => {
                self.check_visible(name, span);
                if self.templates.structs.contains_key(name) && self.symbols.lookup_struct(name).is_none() {
                    return self.check_generic_struct_lit(name, fields, expected, span);
                }
                if let Some(struct_info) = self.symbols.lookup_struct(name) {
                    // Clone fields to avoid borrow conflict
                    let expected_fields = struct_info.fields.clone();
                    
                    // Check all fields are provided with correct types
                    for (field_name, value) in fields {
                        let field_expectation = expected_fields.get(field_name).cloned();
                        let value_ty = self.infer_expecting(value, field_expectation.as_ref());
                        if let Some(expected_ty) = expected_fields.get(field_name) {
                            if !expected_ty.is_assignable_from(&value_ty) {
                                self.errors.push(TypeError::new(
                                    format!(
                                        "field '{}' expects '{}', found '{}'",
                                        field_name,
                                        expected_ty.display_name(),
                                        value_ty.display_name()
                                    ),
                                    span,
                                ));
                            }
                        } else {
                            self.errors.push(TypeError::new(
                                format!("struct '{}' has no field '{}'", name, field_name),
                                span,
                            ));
                        }
                    }
                    ResolvedType::Struct(name.clone())
                } else {
                    self.errors.push(TypeError::new(
                        format!("undefined struct '{}'", name),
                        span,
                    ));
                    ResolvedType::Error
                }
            }
            Expr::ArrayLit(elements, _) => {
                if elements.is_empty() {
                    ResolvedType::Array(Box::new(ResolvedType::Unknown))
                } else {
                    // The first element gives the element type; every
                    // other element is checked against it.
                    let elem_ty = self.infer_expr_type(&elements[0]);
                    for (i, element) in elements.iter().enumerate().skip(1) {
                        let ty = self.infer_expecting(element, Some(&elem_ty));
                        if !elem_ty.is_assignable_from(&ty) {
                            self.errors.push(TypeError::new(
                                format!(
                                    "array element {} type mismatch: expected '{}', found '{}'",
                                    i + 1,
                                    elem_ty.display_name(),
                                    ty.display_name()
                                ),
                                &element.span(),
                            ));
                        }
                    }
                    ResolvedType::Array(Box::new(elem_ty))
                }
            }
            Expr::Match(scrutinee, arms, span) => self.check_match(scrutinee, arms, span),
            // Swift/C++ style expressions
            Expr::CompoundAssign(target, _op, value, span) => {
                let target_ty = self.infer_expr_type(target);
                let value_ty = self.infer_expr_type(value);
                self.check_assignable(target);
                if !target_ty.is_assignable_from(&value_ty) {
                    self.errors.push(TypeError::new(
                        format!("cannot compound assign '{}' to '{}'", value_ty.display_name(), target_ty.display_name()),
                        span,
                    ));
                }
                target_ty
            }
            Expr::PreIncrement(operand, span) | Expr::PreDecrement(operand, span) |  
            Expr::PostIncrement(operand, span) | Expr::PostDecrement(operand, span) => {
                let ty = self.infer_expr_type(operand);
                self.check_assignable(operand);
                if !matches!(ty, ResolvedType::Int | ResolvedType::Float) {
                    self.errors.push(TypeError::new(
                        format!("cannot increment/decrement '{}'", ty.display_name()),
                        span,
                    ));
                }
                ty
            }
            Expr::NullCoalesce(left, right, span) => {
                let left_ty = self.infer_expr_type(left);
                let right_ty = self.infer_expr_type(right);
                // `a ?? b` has the unwrapped type of a; b must fit it.
                let unwrapped = match self.resolve_type(&left_ty) {
                    ResolvedType::Optional(inner) => *inner,
                    other => other,
                };
                if !unwrapped.is_assignable_from(&right_ty) {
                    self.errors.push(TypeError::new(
                        format!(
                            "'??' fallback has type '{}', expected '{}'",
                            right_ty.display_name(),
                            unwrapped.display_name()
                        ),
                        span,
                    ));
                }
                unwrapped
            }
            Expr::OptionalChain(obj, field, span) => {
                let obj_ty = self.infer_expr_type(obj);
                let inner = match self.resolve_type(&obj_ty) {
                    ResolvedType::Optional(inner) => *inner,
                    other => other,
                };
                let field_ty = self.check_member_access(&inner, field, span);
                match field_ty {
                    ResolvedType::Optional(_) | ResolvedType::Error | ResolvedType::Unknown => field_ty,
                    other => ResolvedType::Optional(Box::new(other)),
                }
            }
            Expr::TrailingClosure(callee, body, span) => {
                let callee_ty = self.infer_expr_type(callee);
                self.check_block(body);
                // Return the callee's return type if it's a function
                match callee_ty {
                    ResolvedType::Function { ret, .. } => *ret,
                    _ => ResolvedType::Void
                }
            }
            Expr::Nil(_) => ResolvedType::Unknown,
            Expr::Cast(operand, target, span) => {
                // `as` converts between numeric types only. A value that
                // does not fit the target stops the program at run time.
                let from = self.infer_expr_type(operand);
                let from = self.resolve_type(&from);
                let to = self.resolve_parser_type(target, span);
                let numeric = |t: &ResolvedType| t.is_integer() || *t == ResolvedType::Float;
                if to == ResolvedType::Error {
                    ResolvedType::Error
                } else if !numeric(&to) {
                    self.errors.push(TypeError::new(
                        format!("cannot cast to '{}': 'as' converts between numeric types only", to.display_name()),
                        span,
                    ).with_hint("numeric types are int, float, i8, i16, i32, i64, u8, u16, u32, u64 and usize".to_string()));
                    ResolvedType::Error
                } else if matches!(from, ResolvedType::Unknown | ResolvedType::Error) {
                    to
                } else if !numeric(&from) {
                    self.errors.push(TypeError::new(
                        format!("cannot cast '{}' to '{}': 'as' converts between numeric types only",
                                from.display_name(), to.display_name()),
                        span,
                    ));
                    ResolvedType::Error
                } else {
                    to
                }
            }
            Expr::Await(operand, _) => {
                // Await unwraps the async return type - for now return the inner type
                let operand_ty = self.infer_expr_type(operand);
                // If it's a function call, return the function's return type
                // Otherwise return the operand type itself
                operand_ty
            }
            Expr::Range(start, end, span) => {
                let start_ty = self.infer_expr_type(start);
                let end_ty = self.infer_expr_type(end);
                
                if start_ty != ResolvedType::Int || end_ty != ResolvedType::Int {
                    self.errors.push(TypeError::new(
                        format!(
                            "range bounds must be int, found '{}' and '{}'",
                            start_ty.display_name(),
                            end_ty.display_name()
                        ),
                        span,
                    ));
                }
                // Range produces an array of integers
                ResolvedType::Array(Box::new(ResolvedType::Int))
            }
            Expr::Action(params, return_type, body, _, span) => {
                let param_types: Vec<ResolvedType> = params.iter()
                    .map(|p| self.resolve_parser_type(&p.ty, &p.span))
                    .collect();
                let ret = return_type.as_ref()
                    .map(|t| self.resolve_parser_type(t, span))
                    .unwrap_or(ResolvedType::Void);
                // The body is a function of its own. A variable of the
                // function around it (or `self`) that the body uses is a
                // capture: the action takes its value when it is created.
                self.action_floors.push(self.symbols.depth());
                self.action_captures.push(Vec::new());
                self.symbols.push_scope();
                for (param, ty) in params.iter().zip(param_types.iter()) {
                    if let Err(msg) = self.symbols.define(Symbol {
                        name: param.name.clone(),
                        ty: ty.clone(),
                        mutable: false,
                        kind: SymbolKind::Parameter,
                    }) {
                        self.errors.push(TypeError::new(msg, &param.span));
                    }
                }
                let saved_return = self.current_return_type.replace(ret.clone());
                let saved_throws = std::mem::replace(&mut self.current_fn_throws, false);
                let saved_name = std::mem::replace(&mut self.current_fn_name, "action".to_string());
                let saved_try = std::mem::replace(&mut self.try_depth, 0);
                self.check_block(body);
                self.try_depth = saved_try;
                self.current_fn_name = saved_name;
                self.current_fn_throws = saved_throws;
                self.current_return_type = saved_return;
                self.symbols.pop_scope();
                self.action_floors.pop();
                let captures = self.action_captures.pop().unwrap_or_default();
                self.record(SiteKind::Action, *span, Resolution::Captures(captures));
                ResolvedType::Function {
                    params: param_types,
                    ret: Box::new(ret),
                }
            }
        }
    }

    /// Check a match: every arm's pattern against the scrutinee type, the
    /// bindings in scope for the arm body, a common result type, and
    /// exhaustiveness. Records the resolved patterns and types for lowering.
    fn check_match(&mut self, scrutinee: &Expr, arms: &[crate::parser::MatchArm], span: &Span) -> ResolvedType {
        let inferred = self.infer_expr_type(scrutinee);
        let scrutinee_ty = self.resolve_type(&inferred);

        let mut patterns = Vec::with_capacity(arms.len());
        let mut result: Option<ResolvedType> = None;
        for arm in arms {
            self.symbols.push_scope();
            let pattern = self.check_pattern(&arm.pattern, &scrutinee_ty, &arm.span);
            let arm_ty = self.infer_expr_type(&arm.body);
            self.symbols.pop_scope();
            patterns.push(pattern);

            result = Some(match result {
                None => arm_ty,
                Some(existing) => {
                    if existing.is_assignable_from(&arm_ty) {
                        existing
                    } else if arm_ty.is_assignable_from(&existing) {
                        arm_ty
                    } else {
                        self.errors.push(TypeError::new(
                            format!(
                                "match arms have incompatible types: '{}' and '{}'",
                                existing.display_name(),
                                arm_ty.display_name()
                            ),
                            &arm.span,
                        ));
                        ResolvedType::Error
                    }
                }
            });
        }

        if arms.is_empty() {
            self.errors.push(TypeError::new("match has no arms", span).with_hint("a match needs at least one arm"));
        } else if !matches!(scrutinee_ty, ResolvedType::Error | ResolvedType::Unknown) {
            let missing = self.missing_cases(&patterns.iter().collect::<Vec<_>>(), &scrutinee_ty);
            if !missing.is_empty() {
                self.errors.push(TypeError::new(
                    format!(
                        "match on '{}' is not exhaustive; missing: {}",
                        scrutinee_ty.display_name(),
                        missing.join(", ")
                    ),
                    span,
                ).with_hint(if self.variants.contains_key(&scrutinee_ty.display_name()) {
                    "add an arm for each missing case, or a wildcard arm '_ => ...'".to_string()
                } else {
                    "add a wildcard arm '_ => ...' to cover the remaining values".to_string()
                }));
            }
        }

        let result = result.unwrap_or(ResolvedType::Void);
        // Arms of unknown type (native calls) make the match a statement in C.
        let result_annotation = match &result {
            ResolvedType::Unknown | ResolvedType::Error => Some(Type::Void),
            other => other.to_parser_type(),
        };
        self.record(SiteKind::Match, *span, Resolution::Match {
            scrutinee: scrutinee_ty.to_parser_type(),
            result: result_annotation,
            patterns,
        });
        result
    }

    /// Check one pattern against `ty`, define its bindings in the current
    /// scope and return the pattern with variant cases resolved.
    fn check_pattern(&mut self, pattern: &crate::parser::Pattern, ty: &ResolvedType, span: &Span) -> crate::parser::Pattern {
        use crate::parser::{Pattern, VariantPattern};
        let unchecked = matches!(ty, ResolvedType::Error | ResolvedType::Unknown);
        let variant = match ty {
            ResolvedType::Struct(name) => self.variants.get(name).cloned(),
            _ => None,
        };
        match pattern {
            Pattern::Wildcard => Pattern::Wildcard,
            Pattern::Literal(lit) => {
                let lit_ty = self.infer_literal_type(lit);
                if !unchecked && !ty.is_assignable_from(&lit_ty) {
                    self.errors.push(TypeError::new(
                        format!("pattern of type '{}' cannot match a value of type '{}'", lit_ty.display_name(), ty.display_name()),
                        &lit.span(),
                    ));
                }
                pattern.clone()
            }
            Pattern::Identifier(name) => {
                if let Some(v) = &variant {
                    if let Some(case) = v.case(name) {
                        if !case.fields.is_empty() {
                            self.errors.push(TypeError::new(
                                format!(
                                    "case '{}' of '{}' carries {} value{}; destructure it as '{}({})'",
                                    name, v.name, case.fields.len(), if case.fields.len() == 1 { "" } else { "s" },
                                    name, case.fields.iter().map(|_| "_").collect::<Vec<_>>().join(", ")
                                ),
                                span,
                            ));
                        }
                        return Pattern::Variant(VariantPattern {
                            type_name: Some(v.name.clone()),
                            case: name.clone(),
                            args: Vec::new(),
                            span: *span,
                        });
                    }
                }
                let _ = self.symbols.define(Symbol {
                    name: name.clone(),
                    ty: ty.clone(),
                    mutable: false,
                    kind: SymbolKind::Variable,
                });
                pattern.clone()
            }
            Pattern::Variant(vp) => {
                if unchecked {
                    for arg in &vp.args {
                        self.check_pattern(arg, &ResolvedType::Unknown, &vp.span);
                    }
                    return pattern.clone();
                }
                let names_instance = |checker: &Self, named: &str, v: &VariantInfo| {
                    named == v.name || checker.instances.get(&v.name).map(|i| i.template == named).unwrap_or(false)
                };
                let v = match (&variant, &vp.type_name) {
                    (Some(v), Some(named)) if !names_instance(self, named, v) => {
                        self.errors.push(TypeError::new(
                            format!("pattern '{}.{}' cannot match a value of type '{}'", named, vp.case, ty.display_name()),
                            &vp.span,
                        ));
                        return pattern.clone();
                    }
                    (Some(v), _) => v.clone(),
                    (None, _) => {
                        self.errors.push(TypeError::new(
                            format!("pattern '{}(..)' needs a variant value, found '{}'", vp.case, ty.display_name()),
                            &vp.span,
                        ));
                        return pattern.clone();
                    }
                };
                let case = match v.case(&vp.case) {
                    Some(case) => case.clone(),
                    None => {
                        let cases: Vec<&str> = v.cases.iter().map(|c| c.name.as_str()).collect();
                        self.errors.push(TypeError::new(
                            format!("variant '{}' has no case '{}'; its cases are {}", v.name, vp.case, cases.join(", ")),
                            &vp.span,
                        ));
                        return pattern.clone();
                    }
                };
                if case.fields.len() != vp.args.len() {
                    self.errors.push(TypeError::new(
                        format!(
                            "case '{}' of '{}' carries {} value{}, but the pattern has {}",
                            case.name, v.name, case.fields.len(), if case.fields.len() == 1 { "" } else { "s" }, vp.args.len()
                        ),
                        &vp.span,
                    ));
                }
                let args = vp.args.iter().enumerate()
                    .map(|(i, arg)| {
                        let field_ty = case.fields.get(i).map(|(_, t)| t.clone()).unwrap_or(ResolvedType::Error);
                        self.check_pattern(arg, &field_ty, &vp.span)
                    })
                    .collect();
                Pattern::Variant(VariantPattern {
                    type_name: Some(v.name.clone()),
                    case: vp.case.clone(),
                    args,
                    span: vp.span,
                })
            }
        }
    }

    /// The values of `ty` that none of `patterns` matches, rendered as
    /// patterns the user could add. Empty when the patterns are exhaustive.
    fn missing_cases(&self, patterns: &[&crate::parser::Pattern], ty: &ResolvedType) -> Vec<String> {
        use crate::parser::{Literal, Pattern};
        if patterns.iter().any(|p| p.is_irrefutable()) {
            return Vec::new();
        }
        let variant = match ty {
            ResolvedType::Struct(name) => self.variants.get(name),
            _ => None,
        };
        if let Some(variant) = variant {
            let mut missing = Vec::new();
            for case in &variant.cases {
                let rows: Vec<&Pattern> = patterns.iter().copied()
                    .filter(|p| matches!(p, Pattern::Variant(vp) if vp.case == case.name))
                    .collect();
                let placeholder = || if case.fields.is_empty() {
                    case.name.clone()
                } else {
                    format!("{}({})", case.name, case.fields.iter().map(|_| "_").collect::<Vec<_>>().join(", "))
                };
                if rows.is_empty() {
                    missing.push(placeholder());
                    continue;
                }
                if case.fields.is_empty() {
                    continue;
                }
                let args_of = |p: &Pattern| match p {
                    Pattern::Variant(vp) => vp.args.clone(),
                    _ => Vec::new(),
                };
                if rows.iter().any(|p| args_of(p).iter().all(|a| a.is_irrefutable())) {
                    continue;
                }
                if case.fields.len() == 1 {
                    let subs: Vec<Pattern> = rows.iter().filter_map(|p| args_of(p).into_iter().next()).collect();
                    let sub_refs: Vec<&Pattern> = subs.iter().collect();
                    for m in self.missing_cases(&sub_refs, &case.fields[0].1) {
                        missing.push(format!("{}({})", case.name, m));
                    }
                } else {
                    // Several payload fields: only an arm that binds every field
                    // counts as covering the case.
                    missing.push(placeholder());
                }
            }
            return missing;
        }
        match ty {
            ResolvedType::Bool => {
                let has = |value: bool| patterns.iter().any(|p| matches!(p, Pattern::Literal(Literal::Bool(b, _)) if *b == value));
                let mut missing = Vec::new();
                if !has(true) { missing.push("true".to_string()); }
                if !has(false) { missing.push("false".to_string()); }
                missing
            }
            _ => vec!["_".to_string()],
        }
    }

    fn infer_literal_type(&self, lit: &Literal) -> ResolvedType {
        match lit {
            Literal::Int(_, _) => ResolvedType::Int,
            Literal::Float(_, _) => ResolvedType::Float,
            Literal::String(_, _) => ResolvedType::String,
            Literal::Bool(_, _) => ResolvedType::Bool,
        }
    }

    fn check_binary_op(&mut self, left: &ResolvedType, op: &BinOp, right: &ResolvedType, span: &Span) -> ResolvedType {
        // A runtime native's result (and `nil`) is dynamically typed: let it
        // combine with anything and take the other operand's type.
        if matches!(left, ResolvedType::Unknown) || matches!(right, ResolvedType::Unknown) {
            return match op {
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::And | BinOp::Or => ResolvedType::Bool,
                _ if matches!(left, ResolvedType::Unknown) => right.clone(),
                _ => left.clone(),
            };
        }
        match op {
            // Arithmetic operators
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod => {
                match (left, right) {
                    (ResolvedType::Int, ResolvedType::Int) => ResolvedType::Int,
                    (ResolvedType::Float, ResolvedType::Float) => ResolvedType::Float,
                    (ResolvedType::Float, ResolvedType::Int) => ResolvedType::Float,
                    (ResolvedType::Int, ResolvedType::Float) => ResolvedType::Float,
                    (ResolvedType::String, ResolvedType::String) if *op == BinOp::Add => {
                        ResolvedType::String // String concatenation
                    }
                    _ => {
                        self.errors.push(TypeError::new(
                            format!(
                                "cannot apply operator to '{}' and '{}'",
                                left.display_name(),
                                right.display_name()
                            ),
                            span,
                        ));
                        ResolvedType::Error
                    }
                }
            }
            // Comparison operators
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
                if left == right || 
                   (matches!(left, ResolvedType::Int | ResolvedType::Float) && 
                    matches!(right, ResolvedType::Int | ResolvedType::Float)) {
                    ResolvedType::Bool
                } else {
                    self.errors.push(TypeError::new(
                        format!(
                            "cannot compare '{}' and '{}'",
                            left.display_name(),
                            right.display_name()
                        ),
                        span,
                    ));
                    ResolvedType::Error
                }
            }
            // Logical operators
            BinOp::And | BinOp::Or => {
                if *left == ResolvedType::Bool && *right == ResolvedType::Bool {
                    ResolvedType::Bool
                } else {
                    self.errors.push(TypeError::new(
                        format!(
                            "logical operators require bool operands, found '{}' and '{}'",
                            left.display_name(),
                            right.display_name()
                        ),
                        span,
                    ));
                    ResolvedType::Error
                }
            }
            // Bitwise operators
            BinOp::BitwiseAnd | BinOp::BitwiseOr | BinOp::BitwiseXor | BinOp::ShiftLeft | BinOp::ShiftRight => {
                match (left, right) {
                    (ResolvedType::Int, ResolvedType::Int) => ResolvedType::Int,
                    _ => {
                        self.errors.push(TypeError::new(
                            format!(
                                "bitwise operators require int operands, found '{}' and '{}'",
                                left.display_name(),
                                right.display_name()
                            ),
                            span,
                        ));
                        ResolvedType::Error
                    }
                }
            }
        }
    }

    fn check_unary_op(&mut self, op: &UnaryOp, operand: &ResolvedType, span: &Span) -> ResolvedType {
        match op {
            UnaryOp::Neg => {
                if matches!(operand, ResolvedType::Int | ResolvedType::Float) {
                    operand.clone()
                } else {
                    self.errors.push(TypeError::new(
                        format!("cannot negate '{}'", operand.display_name()),
                        span,
                    ));
                    ResolvedType::Error
                }
            }
            UnaryOp::Not => {
                if *operand == ResolvedType::Bool {
                    ResolvedType::Bool
                } else {
                    self.errors.push(TypeError::new(
                        format!("cannot apply '!' to '{}'", operand.display_name()),
                        span,
                    ));
                    ResolvedType::Error
                }
            }
            UnaryOp::BitwiseNot => {
                if *operand == ResolvedType::Int {
                    ResolvedType::Int
                } else {
                    self.errors.push(TypeError::new(
                        format!("cannot apply '~' to '{}'", operand.display_name()),
                        span,
                    ));
                    ResolvedType::Error
                }
            }
        }
    }

    fn check_call(&mut self, callee: &ResolvedType, args: &[Expr], span: &Span) -> ResolvedType {
        match callee {
            ResolvedType::Function { params, ret } => {
                if args.len() != params.len() {
                    self.errors.push(TypeError::new(
                        format!(
                            "expected {} arguments, found {}",
                            params.len(),
                            args.len()
                        ),
                        span,
                    ));
                    return *ret.clone();
                }

                for (i, (arg, param)) in args.iter().zip(params.iter()).enumerate() {
                    let arg_ty = self.infer_expecting(arg, Some(param));
                    if !param.is_assignable_from(&arg_ty) {
                        self.errors.push(TypeError::new(
                            format!(
                                "argument {} type mismatch: expected '{}', found '{}'",
                                i + 1,
                                param.display_name(),
                                arg_ty.display_name()
                            ),
                            span,
                        ));
                    }
                }

                *ret.clone()
            }
            ResolvedType::Error => ResolvedType::Error,
            _ => {
                self.errors.push(TypeError::new(
                    format!("'{}' is not callable", callee.display_name()),
                    span,
                ));
                ResolvedType::Error
            }
        }
    }

    fn check_member_access(&mut self, obj: &ResolvedType, field: &str, span: &Span) -> ResolvedType {
        match obj {
            ResolvedType::Struct(name) => {
                if let Some(struct_info) = self.symbols.lookup_struct(name) {
                    if let Some(field_ty) = struct_info.fields.get(field) {
                        field_ty.clone()
                    } else {
                        self.errors.push(TypeError::new(
                            format!("struct '{}' has no field '{}'", name, field),
                            span,
                        ));
                        ResolvedType::Error
                    }
                } else {
                    self.errors.push(TypeError::new(
                        format!("undefined struct '{}'", name),
                        span,
                    ));
                    ResolvedType::Error
                }
            }
            ResolvedType::Optional(_) => {
                self.errors.push(TypeError::new(
                    format!(
                        "cannot access field '{}' on optional '{}'; unwrap it with 'if let', '?.' or '??'",
                        field,
                        obj.display_name()
                    ),
                    span,
                ));
                ResolvedType::Error
            }
            ResolvedType::Error => ResolvedType::Error,
            _ => {
                self.errors.push(TypeError::new(
                    format!("cannot access field '{}' on '{}'", field, obj.display_name()),
                    span,
                ));
                ResolvedType::Error
            }
        }
    }

    fn check_index(&mut self, arr: &ResolvedType, idx: &ResolvedType, span: &Span) -> ResolvedType {
        if *idx != ResolvedType::Int {
            self.errors.push(TypeError::new(
                format!("array index must be int, found '{}'", idx.display_name()),
                span,
            ));
        }

        match arr {
            ResolvedType::Array(inner) => *inner.clone(),
            ResolvedType::String => ResolvedType::String, // String indexing returns char/string
            ResolvedType::Error => ResolvedType::Error,
            _ => {
                self.errors.push(TypeError::new(
                    format!("cannot index into '{}'", arr.display_name()),
                    span,
                ));
                ResolvedType::Error
            }
        }
    }
}

impl Default for TypeChecker {
    fn default() -> Self {
        Self::new()
    }
}

/// Type check a multi-file program with the visibility rules of `modules`.
pub fn check_modules(ast: &Ast, modules: &ModuleMap) -> Result<Ast, Vec<TypeError>> {
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("reox-typecheck".to_string())
            .stack_size(CHECK_STACK_BYTES)
            .spawn_scoped(scope, || TypeChecker::with_modules(modules.clone()).check_and_lower(ast));
        match worker {
            Ok(handle) => handle.join().unwrap_or_else(|_| {
                Err(vec![TypeError::new("type checker thread terminated unexpectedly", &Span::default())])
            }),
            Err(_) => TypeChecker::with_modules(modules.clone()).check_and_lower(ast),
        }
    })
}

/// Type check the AST. On success the lowered AST is returned (method calls
/// resolved, untyped `let`s annotated); every type error found is returned
/// together, none is printed.
pub fn check(ast: &Ast) -> Result<Ast, Vec<TypeError>> {
    // The checker recurses over the expression tree, so run it on a thread
    // with a stack large enough for `MAX_EXPR_DEPTH` levels in debug builds.
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("reox-typecheck".to_string())
            .stack_size(CHECK_STACK_BYTES)
            .spawn_scoped(scope, || TypeChecker::new().check_and_lower(ast));
        match worker {
            Ok(handle) => handle.join().unwrap_or_else(|_| {
                Err(vec![TypeError::new("type checker thread terminated unexpectedly", &Span::default())])
            }),
            Err(_) => TypeChecker::new().check_and_lower(ast),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::tokenize;
    use crate::parser::{parse, Pattern};

    fn check_source(source: &str) -> Result<(), Vec<TypeError>> {
        let tokens = tokenize(source).unwrap();
        let ast = parse(&tokens).unwrap();
        let mut checker = TypeChecker::new();
        checker.check_program(&ast)
    }

    #[test]
    fn test_valid_function() {
        let result = check_source(r#"
            fn add(a: int, b: int) -> int {
                return a + b;
            }
        "#);
        assert!(result.is_ok());
    }

    #[test]
    fn test_undefined_variable() {
        let result = check_source(r#"
            fn main() {
                let x: int = y;
            }
        "#);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.iter().any(|e| e.message.contains("undefined")));
    }

    #[test]
    fn test_type_mismatch() {
        let result = check_source(r#"
            fn main() {
                let x: int = "hello";
            }
        "#);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.iter().any(|e| e.message.contains("type mismatch")));
    }

    #[test]
    fn test_return_type_mismatch() {
        let result = check_source(r#"
            fn foo() -> int {
                return "hello";
            }
        "#);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.iter().any(|e| e.message.contains("return type")));
    }

    #[test]
    fn test_struct_field_access() {
        let result = check_source(r#"
            struct Point { x: int, y: int }
            fn main() {
                let p: Point = Point { x: 1, y: 2 };
                let a: int = p.x;
            }
        "#);
        assert!(result.is_ok());
    }

    #[test]
    fn test_invalid_field_access() {
        let result = check_source(r#"
            struct Point { x: int, y: int }
            fn main() {
                let p: Point = Point { x: 1, y: 2 };
                let a: int = p.z;
            }
        "#);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.iter().any(|e| e.message.contains("no field")));
    }

    #[test]
    fn test_function_call_type_check() {
        let result = check_source(r#"
            fn add(a: int, b: int) -> int {
                return a + b;
            }
            fn main() {
                let x: int = add(1, 2);
            }
        "#);
        assert!(result.is_ok());
    }

    #[test]
    fn test_function_wrong_arg_count() {
        let result = check_source(r#"
            fn add(a: int, b: int) -> int {
                return a + b;
            }
            fn main() {
                let x: int = add(1);
            }
        "#);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.iter().any(|e| e.message.contains("arguments")));
    }

    // === Hardening: error paths ===

    #[test]
    fn check_returns_every_error_instead_of_printing() {
        let tokens = tokenize("fn main() { let a: int = \"x\"; let b: bool = 1; }").unwrap();
        let ast = parse(&tokens).unwrap();
        let errors = check(&ast).unwrap_err();
        assert_eq!(errors.len(), 2);
        assert_eq!((errors[0].line(), errors[0].column()), (1, 13));
        assert!(errors[0].display().starts_with("type error[1:13]: type mismatch"));
    }

    #[test]
    fn check_returns_ast_on_success() {
        let tokens = tokenize("fn main() -> int { return 1; }").unwrap();
        let ast = parse(&tokens).unwrap();
        assert_eq!(check(&ast).unwrap().declarations.len(), 1);
    }

    #[test]
    fn type_alias_cycle_does_not_recurse_forever() {
        let result = check_source("typealias A = B; typealias B = A; fn main() { let x: A = 1; }");
        // Whatever the verdict, the checker must terminate and keep its spans.
        if let Err(errors) = result {
            for e in errors { assert!(e.span.line >= 1); }
        }
    }

    #[test]
    fn deep_expression_tree_is_reported_not_overflowed() {
        // Build a left-deep tree by hand, deeper than the checker's limit.
        let span = Span::default();
        let mut expr = Expr::Literal(Literal::Int(1, span));
        for _ in 0..(MAX_EXPR_DEPTH + 10) {
            expr = Expr::Binary(Box::new(expr), BinOp::Add, Box::new(Expr::Literal(Literal::Int(1, span))), span);
        }
        let ast = Ast {
            declarations: vec![Decl::Function(FnDecl {
                name: "main".into(),
                type_params: vec![],
                params: vec![],
                return_type: None,
                body: Block { statements: vec![Stmt::Expr(expr)], span },
                is_async: false,
                throws: false,
                is_pub: false,
                is_static: false,
                is_mut: false,
                span,
            })],
        };
        let errors = check(&ast).unwrap_err();
        assert!(errors.iter().any(|e| e.message.contains("nested deeper than")));
    }

    #[test]
    fn runtime_natives_are_known_to_the_checker() {
        let ok = check_source(r#"
            fn main() {
                println("a", 1);
                let n: int = len([1, 2]);
                let m = map_set(map_new(), "k", 1);
                print();
            }
        "#);
        assert!(ok.is_ok(), "{:?}", ok.err());
    }

    #[test]
    fn user_declarations_shadow_natives() {
        // An extern or fn named like a native replaces it, with its own arity.
        let ok = check_source("extern fn print(s: string); fn main() { print(\"x\"); }");
        assert!(ok.is_ok(), "{:?}", ok.err());
        let errors = check_source("fn len(a: int) -> int { return a; } fn main() { len(1, 2); }").unwrap_err();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.starts_with("expected 1 arguments, found 2"));
    }

    #[test]
    fn native_arguments_are_still_checked() {
        let errors = check_source("fn main() { println(undefined_thing); }").unwrap_err();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("undefined variable 'undefined_thing'"));
    }

    // === Methods and self ===

    const COUNTER: &str = r#"
        struct Counter {
            count: int
            fn value() -> int { return self.count; }
            mut fn bump(by: int) { self.count += by; }
            static fn make() -> Counter { return Counter { count: 0 }; }
        }
    "#;

    fn with_counter(body: &str) -> Result<(), Vec<TypeError>> {
        check_source(&format!("{}\n{}", COUNTER, body))
    }

    fn messages(result: Result<(), Vec<TypeError>>) -> Vec<String> {
        result.unwrap_err().into_iter().map(|e| e.message).collect()
    }

    #[test]
    fn methods_dispatch_on_receiver_type() {
        let ok = with_counter("fn main() { let mut c = Counter.make(); c.bump(2); let v: int = c.value(); }");
        assert!(ok.is_ok(), "{:?}", ok.err());
    }

    #[test]
    fn method_argument_types_are_checked() {
        let msgs = messages(with_counter("fn main() { let mut c = Counter.make(); c.bump(\"x\"); c.value(1); }"));
        assert!(msgs.iter().any(|m| m.contains("argument 1 type mismatch: expected 'int', found 'string'")), "{:?}", msgs);
        assert!(msgs.iter().any(|m| m.contains("expected 0 arguments, found 1")), "{:?}", msgs);
    }

    #[test]
    fn assigning_through_self_requires_a_mut_method() {
        let msgs = messages(check_source("struct P { x: int fn reset() { self.x = 0; } }"));
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].contains("cannot assign through 'self' in method 'reset' of 'P'; declare it with 'mut fn'"), "{}", msgs[0]);
        let msgs = messages(check_source("struct P { x: int fn step() { self.x++; } }"));
        assert!(msgs[0].contains("declare it with 'mut fn'"), "{}", msgs[0]);
    }

    #[test]
    fn mut_methods_need_a_mutable_receiver() {
        let msgs = messages(with_counter("fn main() { let c = Counter.make(); c.bump(1); }"));
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].contains("cannot call mut method 'bump' on immutable variable 'c'; declare it with 'let mut'"), "{}", msgs[0]);
        let msgs = messages(with_counter("fn main() { Counter.make().bump(1); }"));
        assert!(msgs[0].contains("cannot call mut method 'bump' on a temporary value"), "{}", msgs[0]);
        let msgs = messages(with_counter("fn f(c: Counter) { c.bump(1); }"));
        assert!(msgs[0].contains("cannot call mut method 'bump' on parameter 'c'"), "{}", msgs[0]);
        // A mut method may call another mut method on self; a non-mut one may not.
        assert!(with_counter("extension Counter { mut fn twice() { self.bump(1); self.bump(1); } }").is_ok());
        let msgs = messages(with_counter("extension Counter { fn twice() { self.bump(1); } }"));
        assert!(msgs[0].contains("cannot call mut method 'bump' on 'self' in method 'twice'"), "{}", msgs[0]);
    }

    #[test]
    fn self_is_only_available_in_methods() {
        let msgs = messages(check_source("fn main() { let x = self; }"));
        assert!(msgs[0].contains("'self' is only available inside a method body"), "{}", msgs[0]);
        let msgs = messages(check_source("struct P { x: int static fn make() -> int { return self.x; } }"));
        assert!(msgs[0].contains("'self' is only available inside a method body"), "{}", msgs[0]);
    }

    #[test]
    fn static_and_instance_methods_are_not_interchangeable() {
        let msgs = messages(with_counter("fn main() { let v = Counter.value(); }"));
        assert!(msgs[0].contains("method 'value' of 'Counter' needs a receiver"), "{}", msgs[0]);
        let msgs = messages(with_counter("fn main() { let c = Counter.make(); let d = c.make(); }"));
        assert!(msgs[0].contains("'make' is a static method of 'Counter'; call it as 'Counter.make(...)'"), "{}", msgs[0]);
        let msgs = messages(with_counter("fn main() { let c = Counter.make(); let v = c.value; }"));
        assert!(msgs[0].contains("'value' is a method of 'Counter'; call it with parentheses"), "{}", msgs[0]);
        let msgs = messages(with_counter("fn main() { let v = Counter.nothing(); }"));
        assert!(msgs[0].contains("type 'Counter' has no static method 'nothing'"), "{}", msgs[0]);
    }

    #[test]
    fn duplicate_methods_and_unknown_extension_targets_are_errors() {
        let msgs = messages(check_source("struct P { x: int fn f() { } } extension P { fn f() { } }"));
        assert!(msgs[0].contains("method 'f' is already defined for type 'P'"), "{}", msgs[0]);
        let msgs = messages(check_source("extension Nope { fn f() { } }"));
        assert!(msgs[0].contains("extension of undefined type 'Nope'"), "{}", msgs[0]);
    }

    #[test]
    fn layers_and_panels_have_self_too() {
        let ok = check_source(r#"
            layer Button { let label: string; signal on_click; fn title() -> string { return self.label; } }
            panel Main { title: "x", fn root() -> int { return 1; } static fn version() -> int { return 2; } }
            fn main() { let b = Button { label: "ok" }; let t: string = b.title(); let r: int = Main.version(); }
        "#);
        assert!(ok.is_ok(), "{:?}", ok.err());
    }

    #[test]
    fn field_assignment_through_immutable_variable_is_rejected() {
        let msgs = messages(check_source("struct P { x: int } fn main() { let p = P { x: 1 }; p.x = 2; }"));
        assert!(msgs[0].contains("cannot assign to immutable variable 'p'"), "{}", msgs[0]);
        assert!(check_source("struct P { x: int } fn main() { let mut p = P { x: 1 }; p.x = 2; p.x += 1; }").is_ok());
    }

    #[test]
    fn lowering_resolves_method_calls_and_let_types() {
        let tokens = tokenize(&format!("{}\nfn main() {{ let mut c = Counter.make(); c.bump(1); let v = c.value(); }}", COUNTER)).unwrap();
        let ast = parse(&tokens).unwrap();
        let lowered = check(&ast).unwrap();
        let main = match &lowered.declarations[1] { Decl::Function(f) => f, other => panic!("{:?}", other) };
        match &main.body.statements[0] {
            Stmt::Let(l) => {
                assert_eq!(l.ty, Some(Type::Named("Counter".into())));
                assert!(matches!(&l.init, Some(Expr::Call(callee, _, _)) if matches!(callee.as_ref(), Expr::Identifier(n, _) if n == "Counter_make")));
            }
            other => panic!("{:?}", other),
        }
        assert!(matches!(&main.body.statements[1], Stmt::Expr(Expr::MethodCall(_, t, m, args, _)) if t == "Counter" && m == "bump" && args.len() == 1));
        match &main.body.statements[2] {
            Stmt::Let(l) => assert_eq!(l.ty, Some(Type::Int)),
            other => panic!("{:?}", other),
        }
    }

    // === Variant patterns and exhaustiveness ===

    const RESULT: &str = r#"
        variant Result { Ok(int), Err(message: string) }
        variant Maybe { Some(Result), Nothing }
    "#;

    fn with_variants(body: &str) -> Result<(), Vec<TypeError>> {
        check_source(&format!("{}\n{}", RESULT, body))
    }

    #[test]
    fn payload_patterns_bind_typed_values() {
        let ok = with_variants("fn f(r: Result) -> int { return match r { Ok(v) => v + 1, Err(m) => len(m) }; }");
        assert!(ok.is_ok(), "{:?}", ok.err());
        let msgs = messages(with_variants("fn f(r: Result) -> int { return match r { Ok(v) => v + \"x\", Err(m) => 0 }; }"));
        assert!(msgs[0].contains("cannot apply operator to 'int' and 'string'"), "{}", msgs[0]);
    }

    #[test]
    fn missing_cases_are_listed_with_a_hint() {
        let errors = with_variants("fn f(r: Result) -> int { return match r { Ok(v) => v }; }").unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].message, "match on 'Result' is not exhaustive; missing: Err(_)");
        assert!(errors[0].hint.as_deref().unwrap_or("").contains("wildcard arm"));
        let errors = with_variants("fn f(m: Maybe) -> int { return match m { Some(Ok(v)) => v, Nothing => 0 }; }").unwrap_err();
        assert_eq!(errors[0].message, "match on 'Maybe' is not exhaustive; missing: Some(Err(_))");
        let errors = with_variants("fn f(m: Maybe) -> int { return match m { Some(Ok(1)) => 1, Some(Err(_)) => 2 }; }").unwrap_err();
        assert_eq!(errors[0].message, "match on 'Maybe' is not exhaustive; missing: Some(Ok(_)), Nothing");
        assert!(with_variants("fn f(m: Maybe) -> int { return match m { Some(Ok(v)) => v, Some(Err(_)) => -1, Maybe.Nothing => 0 }; }").is_ok());
        assert!(with_variants("fn f(m: Maybe) -> int { return match m { Some(r) => 1, other => 0 }; }").is_ok());
    }

    #[test]
    fn non_variant_matches_need_a_wildcard_or_both_booleans() {
        let errors = check_source("fn f(x: int) -> int { return match x { 1 => 1, 2 => 2 }; }").unwrap_err();
        assert_eq!(errors[0].message, "match on 'int' is not exhaustive; missing: _");
        assert!(errors[0].hint.is_some());
        assert!(check_source("fn f(x: int) -> int { return match x { 1 => 1, _ => 0 }; }").is_ok());
        assert!(check_source("fn f(b: bool) -> int { return match b { true => 1, false => 0 }; }").is_ok());
        let errors = check_source("fn f(b: bool) -> int { return match b { true => 1 }; }").unwrap_err();
        assert_eq!(errors[0].message, "match on 'bool' is not exhaustive; missing: false");
        let errors = check_source("fn f(s: string) -> int { return match s { 1 => 1, _ => 0 }; }").unwrap_err();
        assert!(errors[0].message.contains("pattern of type 'int' cannot match a value of type 'string'"), "{}", errors[0].message);
    }

    #[test]
    fn pattern_shape_errors() {
        let msgs = messages(with_variants("fn f(r: Result) -> int { return match r { Ok(a, b) => a, Err(_) => 0 }; }"));
        assert!(msgs[0].contains("case 'Ok' of 'Result' carries 1 value, but the pattern has 2"), "{}", msgs[0]);
        let msgs = messages(with_variants("fn f(r: Result) -> int { return match r { Ok => 1, Err(_) => 0 }; }"));
        assert!(msgs[0].contains("case 'Ok' of 'Result' carries 1 value; destructure it as 'Ok(_)'"), "{}", msgs[0]);
        let msgs = messages(with_variants("fn f(r: Result) -> int { return match r { Nope(x) => 1, _ => 0 }; }"));
        assert!(msgs[0].contains("variant 'Result' has no case 'Nope'; its cases are Ok, Err"), "{}", msgs[0]);
        let msgs = messages(with_variants("fn f(r: Result) -> int { return match r { Maybe.Some(x) => 1, _ => 0 }; }"));
        assert!(msgs[0].contains("pattern 'Maybe.Some' cannot match a value of type 'Result'"), "{}", msgs[0]);
        let msgs = messages(check_source("fn f(x: int) -> int { return match x { Ok(v) => v, _ => 0 }; }"));
        assert!(msgs[0].contains("pattern 'Ok(..)' needs a variant value, found 'int'"), "{}", msgs[0]);
    }

    #[test]
    fn case_constructors_bare_qualified_and_legacy() {
        let ok = with_variants(r#"
            fn main() {
                let a: Result = Ok(1);
                let b = Result.Err("x");
                let c = Result_Ok(2);
                let d: Maybe = Nothing;
                let e = Maybe.Nothing;
                let f = Some(a);
            }
        "#);
        assert!(ok.is_ok(), "{:?}", ok.err());
        let msgs = messages(with_variants("fn main() { let a = Ok(\"s\"); }"));
        assert!(msgs[0].contains("argument 1 type mismatch: expected 'int', found 'string'"), "{}", msgs[0]);
        let msgs = messages(with_variants("fn main() { let a = Ok; }"));
        assert!(msgs[0].contains("case 'Ok' of 'Result' carries 1 value; construct it as 'Ok(int)'"), "{}", msgs[0]);
        let msgs = messages(with_variants("fn main() { let a = Nothing(1); }"));
        assert!(msgs[0].contains("expected 0 arguments, found 1"), "{}", msgs[0]);
        let msgs = messages(check_source("variant A { None } variant B { None } fn main() { let x = None; }"));
        assert!(msgs[0].contains("ambiguous case 'None': it belongs to 'A' and 'B'; qualify it as 'A.None' or 'B.None'"), "{}", msgs[0]);
        assert!(check_source("variant A { None } variant B { None } fn main() { let x: A = A.None; }").is_ok());
    }

    #[test]
    fn match_lowering_resolves_cases_and_annotates_types() {
        let tokens = tokenize(&format!("{}\nfn f(m: Maybe) -> int {{ return match m {{ Some(Ok(v)) => v, Some(Err(_)) => -1, Nothing => 0 }}; }}", RESULT)).unwrap();
        let ast = parse(&tokens).unwrap();
        let lowered = check(&ast).unwrap();
        let f = match &lowered.declarations[2] { Decl::Function(f) => f, other => panic!("{:?}", other) };
        let ret = match &f.body.statements[0] { Stmt::Return(r) => r.value.as_ref().unwrap(), other => panic!("{:?}", other) };
        let (scrutinee, arms) = match ret {
            Expr::Typed(inner, Type::Int, _) => match inner.as_ref() {
                Expr::Match(s, arms, _) => (s, arms),
                other => panic!("{:?}", other),
            },
            other => panic!("{:?}", other),
        };
        assert!(matches!(scrutinee.as_ref(), Expr::Typed(_, Type::Named(n), _) if n == "Maybe"));
        match &arms[0].pattern {
            Pattern::Variant(vp) => {
                assert_eq!(vp.type_name.as_deref(), Some("Maybe"));
                assert!(matches!(&vp.args[0], Pattern::Variant(inner) if inner.type_name.as_deref() == Some("Result")));
            }
            other => panic!("{:?}", other),
        }
        assert!(matches!(&arms[2].pattern, Pattern::Variant(vp) if vp.case == "Nothing" && vp.type_name.as_deref() == Some("Maybe")));
    }

    #[test]
    fn block_arm_bodies_take_the_value_of_their_last_expression() {
        let ok = with_variants("fn f(r: Result) -> int { return match r { Ok(v) => { let d = v * 2; d } Err(_) => -1 }; }");
        assert!(ok.is_ok(), "{:?}", ok.err());
        let msgs = messages(with_variants("fn f(r: Result) -> int { return match r { Ok(v) => { v } Err(_) => \"no\" }; }"));
        assert!(msgs[0].contains("match arms have incompatible types: 'int' and 'string'"), "{}", msgs[0]);
    }

    // === Generics ===

    const GENERICS: &str = r#"
        variant Option<T> { Some(T), None }
        variant Result<T, E> { Ok(T), Err(E) }
        struct Box<T> { value: T  fn get() -> T { return self.value; }  mut fn set(v: T) { self.value = v; } }
        fn swap<T>(a: T, b: T) -> T { return b; }
    "#;

    fn with_generics(body: &str) -> Result<(), Vec<TypeError>> {
        check_source(&format!("{}\n{}", GENERICS, body))
    }

    fn lowered(body: &str) -> Ast {
        let tokens = tokenize(&format!("{}\n{}", GENERICS, body)).unwrap();
        let ast = parse(&tokens).unwrap();
        check(&ast).unwrap_or_else(|e| panic!("{:?}", e))
    }

    fn decl_names(ast: &Ast) -> Vec<String> {
        ast.declarations.iter().filter_map(|d| match d {
            Decl::Function(f) => Some(f.name.clone()),
            Decl::Struct(s) => Some(s.name.clone()),
            Decl::Variant(v) => Some(v.name.clone()),
            Decl::Extension(e) => Some(format!("extension {}", e.target)),
            _ => None,
        }).collect()
    }

    #[test]
    fn generic_functions_are_instantiated_per_argument_types() {
        let ast = lowered("fn main() { let a: int = swap(1, 2); let b: string = swap(\"x\", \"y\"); let c = swap(3, 4); }");
        let names = decl_names(&ast);
        assert!(names.contains(&"swap__int".to_string()), "{:?}", names);
        assert!(names.contains(&"swap__string".to_string()), "{:?}", names);
        assert!(!names.contains(&"swap".to_string()), "{:?}", names);
        assert_eq!(names.iter().filter(|n| n.as_str() == "swap__int").count(), 1);
        let main = ast.declarations.iter().find_map(|d| match d { Decl::Function(f) if f.name == "main" => Some(f), _ => None }).unwrap();
        match &main.body.statements[0] {
            Stmt::Let(l) => assert!(matches!(&l.init, Some(Expr::Call(callee, _, _)) if matches!(callee.as_ref(), Expr::Identifier(n, _) if n == "swap__int"))),
            other => panic!("{:?}", other),
        }
    }

    #[test]
    fn generic_structs_and_variants_are_mangled_instances() {
        let ast = lowered("fn main() { let b = Box { value: 1 }; let s: Box<string> = Box { value: \"s\" }; let o: Option<int> = Some(1); let r: Result<int, string> = Ok(1); let n: Option<Box<int>> = None; }");
        let names = decl_names(&ast);
        for expected in ["Box__int", "Box__string", "Option__int", "Result__int__string", "Option__Box__int"] {
            assert!(names.contains(&expected.to_string()), "missing {} in {:?}", expected, names);
        }
        assert!(!names.contains(&"Box".to_string()));
        let box_int = ast.declarations.iter().find_map(|d| match d { Decl::Struct(s) if s.name == "Box__int" => Some(s), _ => None }).unwrap();
        assert_eq!(box_int.fields[0].ty, Type::Int);
        assert_eq!(box_int.methods.len(), 2);
        assert_eq!(box_int.methods[0].return_type, Some(Type::Int));
        let main = ast.declarations.iter().find_map(|d| match d { Decl::Function(f) if f.name == "main" => Some(f), _ => None }).unwrap();
        match &main.body.statements[0] {
            Stmt::Let(l) => {
                assert_eq!(l.ty, Some(Type::Named("Box__int".into())));
                assert!(matches!(&l.init, Some(Expr::StructLit(n, _, _)) if n == "Box__int"));
            }
            other => panic!("{:?}", other),
        }
        match &main.body.statements[2] {
            Stmt::Let(l) => assert!(matches!(&l.init, Some(Expr::Call(c, _, _)) if matches!(c.as_ref(), Expr::Identifier(n, _) if n == "Option__int_Some"))),
            other => panic!("{:?}", other),
        }
        match &main.body.statements[4] {
            Stmt::Let(l) => assert!(matches!(&l.init, Some(Expr::Identifier(n, _)) if n == "Option__Box__int_None")),
            other => panic!("{:?}", other),
        }
    }

    #[test]
    fn methods_of_instances_dispatch_and_check_with_substituted_types() {
        assert!(with_generics("fn main() { let mut b = Box { value: 1 }; b.set(2); let v: int = b.get(); }").is_ok());
        let msgs = messages(with_generics("fn main() { let mut b = Box { value: 1 }; b.set(\"s\"); }"));
        assert!(msgs[0].contains("argument 1 type mismatch: expected 'int', found 'string'"), "{}", msgs[0]);
        let msgs = messages(with_generics("fn main() { let b = Box { value: 1 }; let s: string = b.get(); }"));
        assert!(msgs[0].contains("type mismatch: expected 'string', found 'int'"), "{}", msgs[0]);
    }

    #[test]
    fn type_arguments_come_from_the_expected_type_when_needed() {
        assert!(with_generics("fn f() -> Option<int> { return None; }").is_ok());
        assert!(with_generics("fn f() -> Result<int, string> { return Ok(1); }").is_ok());
        assert!(with_generics("fn g(o: Option<int>) { } fn f() { g(None); g(Some(1)); }").is_ok());
        assert!(with_generics("fn f() { let o: Option<Option<int>> = Some(None); }").is_ok());
        let errors = with_generics("fn f() { let n = None; }").unwrap_err();
        assert_eq!(errors[0].message, "cannot infer type parameter 'T' of 'Option'");
        assert!(errors[0].hint.is_some());
        let errors = with_generics("fn f() { let r = Ok(1); }").unwrap_err();
        assert_eq!(errors[0].message, "cannot infer type parameter 'E' of 'Result'");
        let msgs = messages(with_generics("fn f() -> Option<int> { return Some(\"s\"); }"));
        assert!(msgs[0].contains("argument of type 'string' does not fit parameter type 'T' of 'Option'"), "{}", msgs[0]);
    }

    #[test]
    fn generic_type_misuse_is_reported() {
        let msgs = messages(with_generics("fn f(b: Box) { }"));
        assert!(msgs[0].contains("generic type 'Box' needs 1 type argument"), "{}", msgs[0]);
        let msgs = messages(with_generics("fn f(b: Box<int, int>) { }"));
        assert!(msgs[0].contains("'Box' expects 1 type argument, found 2"), "{}", msgs[0]);
        let msgs = messages(with_generics("fn f() { let x = swap(1, \"a\"); }"));
        assert!(msgs[0].contains("argument of type 'string' does not fit parameter type 'T' of 'swap'"), "{}", msgs[0]);
        let msgs = messages(with_generics("fn f() { let x = swap; }"));
        assert!(msgs[0].contains("'swap' is generic and cannot be used as a value"), "{}", msgs[0]);
        let msgs = messages(with_generics("extension Box { fn h() { } }"));
        assert!(msgs[0].contains("extension of undefined type 'Box'"), "{}", msgs[0]);
        let msgs = messages(with_generics("extension Box<U> { fn h() { } }"));
        assert!(msgs[0].contains("must name its type parameters as declared: <T>"), "{}", msgs[0]);
        let msgs = messages(with_generics("fn show<T: Nope>(x: T) { } fn f() { show(1); }"));
        assert!(msgs[0].contains("undefined protocol 'Nope' in the bound"), "{}", msgs[0]);
    }

    #[test]
    fn protocol_bounds_are_checked_at_instantiation() {
        let src = r#"
            protocol Drawable { fn draw() -> string; }
            struct Circle { r: int }
            extension Circle : Drawable { fn draw() -> string { return "o"; } }
            fn show<T: Drawable>(x: T) -> string { return x.draw(); }
        "#;
        assert!(check_source(&format!("{} fn main() {{ let s: string = show(Circle {{ r: 1 }}); }}", src)).is_ok());
        let errors = check_source(&format!("{} fn main() {{ show(1); }}", src)).unwrap_err();
        assert_eq!(errors[0].message, "type 'int' does not conform to protocol 'Drawable', required by type parameter 'T' of 'show'");
        assert!(errors[0].hint.as_deref().unwrap_or("").contains("extension int : Drawable"));
    }

    #[test]
    fn generic_extensions_apply_to_every_instance() {
        let ast = lowered("extension Box<T> { fn same() -> Box<T> { return Box { value: self.value }; } } fn main() { let b = Box { value: 1 }.same(); let s = Box { value: \"x\" }.same(); }");
        let names = decl_names(&ast);
        assert!(names.contains(&"extension Box__int".to_string()), "{:?}", names);
        assert!(names.contains(&"extension Box__string".to_string()), "{:?}", names);
    }

    #[test]
    fn nested_patterns_on_generic_variants_check_and_lower() {
        let ok = with_generics("fn f(o: Option<Result<int, string>>) -> int { return match o { Some(Ok(v)) => v, Some(Err(_)) => -1, None => 0 }; }");
        assert!(ok.is_ok(), "{:?}", ok.err());
        let errors = with_generics("fn f(o: Option<int>) -> int { return match o { Some(v) => v }; }").unwrap_err();
        assert_eq!(errors[0].message, "match on 'Option__int' is not exhaustive; missing: None");
        assert!(with_generics("fn f(o: Option<int>) -> int { return match o { Option.Some(v) => v, Option.None => 0 }; }").is_ok());
    }

    #[test]
    fn runaway_instantiation_is_cut_off() {
        let errors = with_generics("fn grow<T>(x: T) -> int { return grow(Box { value: x }); } fn main() { grow(1); }").unwrap_err();
        assert!(errors.iter().any(|e| e.message.contains(&format!("more than {} instantiations", MAX_INSTANTIATIONS))), "{:?}", errors);
    }

    // === Protocol conformance ===

    const DRAWABLE: &str = r#"
        struct Rect { w: int, h: int }
        protocol Drawable { fn draw(scale: int) -> string; fn bounds() -> Rect; }
        struct Circle { r: int }
    "#;

    fn with_drawable(body: &str) -> Result<(), Vec<TypeError>> {
        check_source(&format!("{}\n{}", DRAWABLE, body))
    }

    #[test]
    fn conforming_extension_is_accepted() {
        let ok = with_drawable(r#"
            extension Circle : Drawable {
                fn draw(scale: int) -> string { return "o"; }
                fn bounds() -> Rect { return Rect { w: self.r * 2, h: self.r * 2 }; }
            }
        "#);
        assert!(ok.is_ok(), "{:?}", ok.err());
        // Methods may come from the struct body or another extension.
        let ok = with_drawable(r#"
            struct Square { s: int  fn draw(scale: int) -> string { return "[]"; } }
            extension Square { fn bounds() -> Rect { return Rect { w: self.s, h: self.s }; } }
            extension Square : Drawable { }
        "#);
        assert!(ok.is_ok(), "{:?}", ok.err());
    }

    #[test]
    fn missing_and_mismatched_methods_are_listed_in_one_diagnostic() {
        let errors = with_drawable(r#"
            extension Circle : Drawable {
                fn draw(scale: string) -> string { return "o"; }
            }
        "#).unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].message,
            "type 'Circle' does not conform to protocol 'Drawable': method 'draw' has signature 'draw(string) -> string' but the protocol requires 'draw(int) -> string'; missing method 'bounds() -> Rect'"
        );
        assert_eq!(errors[0].hint.as_deref(), Some("implement the listed methods in 'extension Circle : Drawable { ... }'"));
    }

    #[test]
    fn mutability_and_staticness_must_match_the_protocol() {
        let errors = with_drawable(r#"
            extension Circle : Drawable {
                mut fn draw(scale: int) -> string { self.r = scale; return "o"; }
                static fn bounds() -> Rect { return Rect { w: 1, h: 1 }; }
            }
        "#).unwrap_err();
        assert!(errors[0].message.contains("method 'draw' is 'mut fn' but the protocol declares it 'fn'"), "{}", errors[0].message);
        assert!(errors[0].message.contains("method 'bounds' must not be 'static' as in the protocol"), "{}", errors[0].message);
        let ok = check_source("protocol Counter { mut fn bump(); } struct C { n: int } extension C : Counter { fn bump() { } }");
        assert!(ok.is_ok(), "a non-mut method satisfies a mut requirement: {:?}", ok.err());
    }

    #[test]
    fn failed_conformance_does_not_satisfy_bounds() {
        let errors = with_drawable(r#"
            extension Circle : Drawable { }
            fn show<T: Drawable>(x: T) { }
            fn main() { show(Circle { r: 1 }); }
        "#).unwrap_err();
        assert!(errors.iter().any(|e| e.message.starts_with("type 'Circle' does not conform to protocol 'Drawable': missing method")), "{:?}", errors);
        assert!(errors.iter().any(|e| e.message == "type 'Circle' does not conform to protocol 'Drawable', required by type parameter 'T' of 'show'"), "{:?}", errors);
        let errors = with_drawable("extension Circle : Nope { }").unwrap_err();
        assert_eq!(errors[0].message, "undefined protocol 'Nope'");
    }

    #[test]
    fn generic_extension_conformance_is_checked_per_instance() {
        let src = r#"
            protocol Show { fn show() -> string; }
            struct Box<T> { value: T }
            extension Box<T> : Show { fn show() -> string { return "box"; } }
            fn describe<T: Show>(x: T) -> string { return x.show(); }
            fn main() { let s: string = describe(Box { value: 1 }); }
        "#;
        assert!(check_source(src).is_ok(), "{:?}", check_source(src).err());
        let bad = r#"
            protocol Show { fn show() -> string; }
            struct Box<T> { value: T }
            extension Box<T> : Show { fn show() -> int { return 1; } }
            fn main() { let b: Box<int> = Box { value: 1 }; }
        "#;
        let errors = check_source(bad).unwrap_err();
        assert!(errors[0].message.starts_with("type 'Box__int' does not conform to protocol 'Show': method 'show' has signature 'show() -> int'"), "{}", errors[0].message);
    }

    #[test]
    fn protocols_are_not_types() {
        let errors = with_drawable("fn f(d: Drawable) { }").unwrap_err();
        assert_eq!(errors[0].message, "protocol 'Drawable' cannot be used as a type");
        assert!(errors[0].hint.as_deref().unwrap_or("").contains("fn f<T: Drawable>(x: T)"));
        let errors = with_drawable("fn f() { let d: Drawable = 1; }").unwrap_err();
        assert_eq!(errors[0].message, "protocol 'Drawable' cannot be used as a type");
    }

    // === Modules ===

    /// Check a program made of several files. `files[0]` is the entry;
    /// `imports[i]` lists the indices file i imports.
    fn check_files(files: &[(&str, &str)], imports: &[Vec<u32>]) -> Result<Ast, Vec<TypeError>> {
        let mut declarations = Vec::new();
        let mut names = Vec::new();
        for (id, (name, source)) in files.iter().enumerate() {
            let mut tokens = tokenize(source).unwrap();
            for t in tokens.iter_mut() { t.span.file = id as u32; }
            let ast = parse(&tokens).unwrap();
            declarations.extend(ast.declarations);
            names.push(name.to_string());
        }
        let modules = ModuleMap { names, imports: imports.to_vec() };
        check_modules(&Ast { declarations }, &modules)
    }

    const SHAPES: &str = "pub struct Circle { r: int  pub fn area() -> int { return self.r * self.r * 3; } fn secret() -> int { return 1; } } pub fn make(r: int) -> Circle { return Circle { r: r }; } fn helper() -> int { return 2; } pub variant Shade { Light, Dark }";

    #[test]
    fn pub_items_of_imported_modules_are_usable_unqualified_and_qualified() {
        let ok = check_files(
            &[("main", "fn main() -> int { let c = make(2); let d: Circle = shapes.make(3); let s: Shade = Light; return c.area() + d.area(); }"), ("shapes", SHAPES)],
            &[vec![1], vec![]],
        );
        assert!(ok.is_ok(), "{:?}", ok.err());
        let ast = ok.unwrap();
        let main = ast.declarations.iter().find_map(|d| match d { Decl::Function(f) if f.name == "main" => Some(f), _ => None }).unwrap();
        match &main.body.statements[1] {
            Stmt::Let(l) => assert!(matches!(&l.init, Some(Expr::Call(c, _, _)) if matches!(c.as_ref(), Expr::Identifier(n, _) if n == "make"))),
            other => panic!("{:?}", other),
        }
    }

    #[test]
    fn private_items_and_methods_are_rejected_across_files() {
        let errors = check_files(
            &[("main", "fn main() -> int { let c = make(1); return helper() + c.secret() + shapes.helper(); }"), ("shapes", SHAPES)],
            &[vec![1], vec![]],
        ).unwrap_err();
        let msgs: Vec<&str> = errors.iter().map(|e| e.message.as_str()).collect();
        assert!(msgs.contains(&"'helper' is private to module 'shapes'"), "{:?}", msgs);
        assert!(msgs.contains(&"method 'secret' of 'Circle' is private to module 'shapes'"), "{:?}", msgs);
        assert!(errors.iter().any(|e| e.hint.as_deref() == Some("declare it 'pub' in 'shapes'")), "{:?}", errors);
        assert_eq!(errors[0].span.file, 0);
    }

    #[test]
    fn items_of_modules_not_imported_are_rejected_with_a_hint() {
        let errors = check_files(
            &[("main", "fn main() -> int { let c: Circle = make(1); return 0; }"), ("shapes", SHAPES)],
            &[vec![], vec![]],
        ).unwrap_err();
        assert_eq!(errors[0].message, "'Circle' is defined in module 'shapes', which this file does not import");
        assert_eq!(errors[0].hint.as_deref(), Some("add 'import shapes;' at the top of the file"));
    }

    #[test]
    fn qualified_access_to_unknown_items_and_module_own_privates_work() {
        let errors = check_files(
            &[("main", "fn main() -> int { return shapes.nothing(); }"), ("shapes", SHAPES)],
            &[vec![1], vec![]],
        ).unwrap_err();
        assert_eq!(errors.len(), 1, "{:?}", errors);
        assert_eq!(errors[0].message, "module 'shapes' has no public item 'nothing'");
        // A module may use its own private items freely.
        let ok = check_files(
            &[("main", "fn main() { }"), ("shapes", &format!("{} pub fn uses() -> int {{ return helper() + make(1).secret(); }}", SHAPES))],
            &[vec![1], vec![]],
        );
        assert!(ok.is_ok(), "{:?}", ok.err());
    }

    // === Implicit self ===

    #[test]
    fn bare_field_names_inside_methods_read_through_self() {
        let tokens = tokenize("struct P { x: int  fn get() -> int { return x; }  mut fn bump() { x += 1; }  fn bad() { x = 2; } }").unwrap();
        let ast = parse(&tokens).unwrap();
        let errors = check(&ast).unwrap_err();
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("cannot assign through 'self' in method 'bad'"), "{}", errors[0].message);
        let tokens = tokenize("struct P { x: int  fn get() -> int { return x; } }").unwrap();
        let ast = parse(&tokens).unwrap();
        let lowered = check(&ast).unwrap();
        let s = match &lowered.declarations[0] { Decl::Struct(s) => s, other => panic!("{:?}", other) };
        match &s.methods[0].body.statements[0] {
            Stmt::Return(r) => assert!(matches!(&r.value, Some(Expr::Member(obj, f, _)) if matches!(obj.as_ref(), Expr::SelfRef(_)) && f == "x")),
            other => panic!("{:?}", other),
        }
        // A local still shadows the field.
        assert!(check_source("struct P { x: int  fn get() -> string { let x = \"s\"; return x; } }").is_ok());
    }
    // === ARC and typed errors ===

    fn first_error(source: &str) -> String {
        check_source(source).unwrap_err()[0].message.clone()
    }

    #[test]
    fn weak_requires_a_reference_type() {
        let msg = first_error("fn main() { weak let n = 1; }");
        assert!(msg.contains("weak binding 'n' requires a reference type"), "{}", msg);
        let msg = first_error("ref struct N { weak count: int }");
        assert!(msg.contains("weak field 'count' requires a reference type"), "{}", msg);
        let msg = first_error("struct V { weak s: string }");
        assert!(msg.contains("only allowed in a 'ref struct'"), "{}", msg);
        assert!(check_source("ref struct N { weak next: N } fn main() { let n = N { }; weak let w = n; }").is_ok());
    }

    #[test]
    fn weak_slots_read_as_optional() {
        let msg = first_error(r#"
            ref struct N { value: int, weak parent: N }
            fn main() { let n = N { value: 1 }; let v: int = n.parent.value; }
        "#);
        assert!(msg.contains("cannot access field 'value' on optional 'N?'"), "{}", msg);
        assert!(check_source(r#"
            ref struct N { value: int, weak parent: N }
            fn main() {
                let n = N { value: 1 };
                if let p = n.parent { let v: int = p.value; }
                let w: int = n.parent?.value ?? 0;
                let mut q = N { value: 2 };
                q.parent = n;
            }
        "#).is_ok());
    }

    #[test]
    fn mutation_through_immutable_binding_is_an_error() {
        let msg = first_error("ref struct N { value: int } fn main() { let n = N { value: 1 }; n.value = 2; }");
        assert!(msg.contains("cannot assign to immutable variable 'n'"), "{}", msg);
        let msg = first_error("fn main() { let a: [int] = [1]; a[0] = 2; }");
        assert!(msg.contains("cannot assign to immutable variable 'a'"), "{}", msg);
        assert!(check_source("ref struct N { value: int } fn main() { let mut n = N { value: 1 }; n.value = 2; }").is_ok());
    }

    #[test]
    fn throw_requires_an_error_type_and_a_throwing_context() {
        let msg = first_error("fn f() throws { throw 1; }");
        assert!(msg.contains("does not conform to protocol Error"), "{}", msg);
        let msg = first_error("ref struct E { } fn f() throws { throw E { }; }");
        assert!(msg.contains("does not conform to protocol Error"), "{}", msg);
        let msg = first_error("ref struct E { } extension E: Error { } fn f() { throw E { }; }");
        assert!(msg.contains("'throw' in function 'f' which is not declared 'throws'"), "{}", msg);
        assert!(check_source("ref struct E { } extension E: Error { } fn f() throws { throw E { }; }").is_ok());
        assert!(check_source("ref struct E { } extension E: Error { } fn f() { try { throw E { }; } catch e { } }").is_ok());
    }

    #[test]
    fn throwing_calls_need_try_and_vice_versa() {
        let base = "ref struct E { } extension E: Error { } fn risky() throws -> int { return 1; } fn safe() -> int { return 2; }";
        let msg = first_error(&format!("{} fn main() {{ let v = risky(); }}", base));
        assert!(msg.contains("call to throwing function 'risky' must be marked with 'try'"), "{}", msg);
        let msg = first_error(&format!("{} fn main() {{ try {{ let v = try safe(); }} catch e {{ }} }}", base));
        assert!(msg.contains("'try' applied to a call of 'safe', which does not throw"), "{}", msg);
        let msg = first_error(&format!("{} fn main() {{ let v = try risky(); }}", base));
        assert!(msg.contains("'try' in function 'main' which is not declared 'throws'"), "{}", msg);
        assert!(check_source(&format!("{} fn g() throws -> int {{ return try risky(); }}", base)).is_ok());
        assert!(check_source(&format!("{} fn main() {{ try {{ let v = try risky(); }} catch e {{ }} }}", base)).is_ok());
    }

    #[test]
    fn catch_patterns_bind_typed_errors() {
        let base = "ref struct E { code: int } extension E: Error { } fn risky() throws { throw E { code: 1 }; }";
        assert!(check_source(&format!("{} fn main() {{ try {{ try risky(); }} catch e as E {{ let c: int = e.code; }} }}", base)).is_ok());
        let msg = first_error(&format!("{} fn main() {{ try {{ try risky(); }} catch e {{ let c: int = e.code; }} }}", base));
        assert!(msg.contains("no field 'code'") || msg.contains("undefined struct 'Error'"), "{}", msg);
        let msg = first_error(&format!("{} fn main() {{ try {{ try risky(); }} catch e as int {{ }} }}", base));
        assert!(msg.contains("catch pattern type 'int' is not a 'ref struct'"), "{}", msg);
    }

    #[test]
    fn main_cannot_throw() {
        let msg = first_error("fn main() throws { }");
        assert!(msg.contains("'main' cannot be declared 'throws'"), "{}", msg);
    }

    #[test]
    fn map_types_and_optional_suffix_parse_and_check() {
        assert!(check_source("fn f(m: [string: int], s: string?) -> int? { return nil; }").is_ok());
        let msg = first_error("fn main() { let m: [string: int] = 1; }");
        assert!(msg.contains("expected '[string: int]'") || msg.contains("Map<string, int>"), "{}", msg);
    }
}
