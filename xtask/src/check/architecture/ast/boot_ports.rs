use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use super::super::test_layout::test_harness::attributes::excluded_from_production;

type NamePath = Vec<String>;
type Scopes = BTreeMap<Scope, Bindings>;
type Symbols = BTreeSet<Symbol>;
type Lookups = BTreeSet<(Scope, String)>;

const APPLICATION: &str = "ryframe_application";

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Scope {
    module: NamePath,
    blocks: Vec<usize>,
}

impl Scope {
    fn module(path: NamePath) -> Self {
        Self {
            module: path,
            blocks: Vec::new(),
        }
    }

    fn child_module(&self, name: &str) -> NamePath {
        let mut path = self.module.clone();
        path.push(name.to_owned());
        path
    }

    fn block(&self, node: Node<'_>) -> Self {
        let mut scope = self.clone();
        scope.blocks.push(node.start_byte());
        scope
    }
}

#[derive(Default)]
struct Bindings {
    names: BTreeMap<String, Vec<Binding>>,
    globs: Vec<NamePath>,
}

enum Binding {
    Trait(NamePath),
    Module(NamePath),
    Import(NamePath),
    Other,
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum Symbol {
    Trait(NamePath),
    Module(NamePath),
}

struct Implementation {
    file: String,
    line: usize,
    scope: Scope,
    trait_path: NamePath,
    receiver: String,
}

#[derive(Default)]
pub(super) struct BootPorts {
    scopes: Scopes,
    excluded_modules: BTreeSet<NamePath>,
    module_declarations: BTreeMap<NamePath, bool>,
    implementations: Vec<Implementation>,
}

impl BootPorts {
    pub(super) fn collect(&mut self, file: &str, source: &str, root: Node<'_>) {
        if let Some(module) = source_module(file) {
            self.items(file, source, root, &Scope::module(module));
        }
    }

    pub(super) fn validate(&self, errors: &mut Vec<String>) -> usize {
        let before = errors.len();
        for implementation in &self.implementations {
            if (1..=implementation.scope.module.len()).any(|length| {
                let module = &implementation.scope.module[..length];
                self.excluded_modules.contains(module)
                    || self.module_declarations.get(module) == Some(&false)
            }) {
                continue;
            }
            let mut lookups = Lookups::new();
            let symbols = self.resolve(
                &implementation.scope,
                &implementation.trait_path,
                &mut lookups,
            );
            for symbol in symbols {
                if let Symbol::Trait(trait_path) = symbol
                    && trait_path.first().is_some_and(|part| part == APPLICATION)
                {
                    errors.push(format!(
                        "组合根不得实现应用端口：{}:{} {} for {}",
                        implementation.file,
                        implementation.line,
                        trait_path.join("::"),
                        implementation.receiver,
                    ));
                }
            }
        }
        errors.len() - before
    }

    fn items(&mut self, file: &str, source: &str, container: Node<'_>, scope: &Scope) {
        let mut cursor = container.walk();
        let inner = container
            .named_children(&mut cursor)
            .filter(|node| node.kind() == "inner_attribute_item")
            .collect::<Vec<_>>();
        if excluded_from_production(&inner, source) {
            if scope.blocks.is_empty() {
                self.excluded_modules.insert(scope.module.clone());
            }
            return;
        }

        let mut attributes = Vec::new();
        for node in container.named_children(&mut cursor) {
            match node.kind() {
                "attribute_item" => {
                    attributes.push(node);
                    continue;
                }
                "inner_attribute_item" | "line_comment" | "block_comment" => continue,
                _ => {}
            }
            let excluded = excluded_from_production(&attributes, source);
            attributes.clear();
            if excluded {
                if node.kind() == "mod_item"
                    && node.child_by_field_name("body").is_none()
                    && let Some(name) = node.child_by_field_name("name")
                {
                    self.module_declarations
                        .entry(scope.child_module(name_text(name, source)))
                        .or_insert(false);
                }
            } else {
                self.item(file, source, node, scope);
            }
        }
    }

    fn item(&mut self, file: &str, source: &str, node: Node<'_>, scope: &Scope) {
        match node.kind() {
            "mod_item" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let name = name_text(name, source);
                    let module = scope.child_module(name);
                    self.bind(scope, name, Binding::Module(module.clone()));
                    if let Some(body) = node.child_by_field_name("body") {
                        self.items(file, source, body, &Scope::module(module));
                    } else {
                        self.module_declarations.insert(module, true);
                    }
                }
                return;
            }
            "use_declaration" => {
                if let Some(argument) = node.child_by_field_name("argument") {
                    let bindings = self.scopes.entry(scope.clone()).or_default();
                    read_use(argument, source, &[], bindings);
                }
            }
            "extern_crate_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let alias = node.child_by_field_name("alias").unwrap_or(name);
                    let path = vec![String::new(), name_text(name, source).to_owned()];
                    self.bind(scope, name_text(alias, source), Binding::Import(path));
                }
            }
            "trait_item" | "type_item" | "struct_item" | "enum_item" | "union_item" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let name = name_text(name, source);
                    let binding = if node.kind() == "trait_item" {
                        Binding::Trait(scope.child_module(name))
                    } else {
                        Binding::Other
                    };
                    self.bind(scope, name, binding);
                }
            }
            "impl_item" if in_boot(&scope.module) => {
                if let Some(trait_node) = node.child_by_field_name("trait")
                    && let Some(receiver) = node.child_by_field_name("type")
                {
                    self.implementations.push(Implementation {
                        file: file.to_owned(),
                        line: node.start_position().row + 1,
                        scope: scope.clone(),
                        trait_path: path_parts(trait_node, source),
                        receiver: source[receiver.byte_range()].to_owned(),
                    });
                }
            }
            _ => {}
        }
        if in_boot(&scope.module) {
            self.nested_items(file, source, node, scope);
        }
    }

    fn nested_items(&mut self, file: &str, source: &str, node: Node<'_>, scope: &Scope) {
        if matches!(node.kind(), "block" | "declaration_list") {
            self.items(file, source, node, &scope.block(node));
        } else if !matches!(node.kind(), "macro_invocation" | "macro_definition") {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                self.nested_items(file, source, child, scope);
            }
        }
    }

    fn bind(&mut self, scope: &Scope, name: &str, binding: Binding) {
        self.scopes
            .entry(scope.clone())
            .or_default()
            .names
            .entry(name.to_owned())
            .or_default()
            .push(binding);
    }

    fn resolve(&self, scope: &Scope, path: &[String], lookups: &mut Lookups) -> Symbols {
        let Some((first, rest)) = path.split_first() else {
            return Symbols::new();
        };
        let (roots, tail) = match first.as_str() {
            "" if rest.first().is_some_and(|part| part == APPLICATION) => {
                (module_symbol(vec![APPLICATION.to_owned()]), &rest[1..])
            }
            "crate" => (module_symbol(scope.module[..1].to_vec()), rest),
            "self" => (module_symbol(scope.module.clone()), rest),
            "super" => {
                let parents = 1 + rest.iter().take_while(|part| *part == "super").count();
                if parents >= scope.module.len() {
                    return Symbols::new();
                }
                let parent = scope.module[..scope.module.len() - parents].to_vec();
                (module_symbol(parent), &path[parents..])
            }
            "" => return Symbols::new(),
            name => {
                let mut scope = scope.clone();
                let roots = loop {
                    if let Some(symbols) = self.lookup(&scope, name, lookups) {
                        break symbols;
                    }
                    if scope.blocks.pop().is_none() {
                        break if name == APPLICATION {
                            module_symbol(vec![APPLICATION.to_owned()])
                        } else {
                            Symbols::new()
                        };
                    }
                };
                (roots, rest)
            }
        };
        tail.iter().fold(roots, |parents, name| {
            parents
                .into_iter()
                .filter_map(|symbol| match symbol {
                    Symbol::Module(path) => self.lookup(&Scope::module(path), name, lookups),
                    Symbol::Trait(_) => None,
                })
                .flatten()
                .collect()
        })
    }

    fn lookup(&self, scope: &Scope, name: &str, lookups: &mut Lookups) -> Option<Symbols> {
        let bindings = self.scopes.get(scope)?;
        let key = (scope.clone(), name.to_owned());
        if !lookups.insert(key.clone()) {
            return None;
        }
        let result = if let Some(entries) = bindings.names.get(name) {
            Some(
                entries
                    .iter()
                    .flat_map(|entry| match entry {
                        Binding::Trait(path) => Symbols::from([Symbol::Trait(path.clone())]),
                        Binding::Module(path) => module_symbol(path.clone()),
                        Binding::Import(path) => self.resolve(scope, path, lookups),
                        Binding::Other => Symbols::new(),
                    })
                    .collect(),
            )
        } else {
            let mut symbols = Symbols::new();
            for glob in &bindings.globs {
                for target in self.resolve(scope, glob, lookups) {
                    if let Symbol::Module(path) = target
                        && let Some(imports) = self.lookup(&Scope::module(path), name, lookups)
                    {
                        symbols.extend(imports);
                    }
                }
            }
            (!symbols.is_empty()).then_some(symbols)
        };
        lookups.remove(&key);
        result
    }
}

fn read_use(node: Node<'_>, source: &str, prefix: &[String], bindings: &mut Bindings) {
    match node.kind() {
        "use_list" => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                read_use(child, source, prefix, bindings);
            }
        }
        "scoped_use_list" => {
            let mut path = prefix.to_vec();
            if let Some(parent) = node.child_by_field_name("path") {
                path.extend(path_parts(parent, source));
            }
            if let Some(list) = node.child_by_field_name("list") {
                read_use(list, source, &path, bindings);
            }
        }
        "use_wildcard" => {
            let mut path = prefix.to_vec();
            if let Some(parent) = node.named_child(0) {
                path.extend(path_parts(parent, source));
            }
            bindings.globs.push(path);
        }
        "use_as_clause" => {
            if let (Some(path), Some(alias)) = (
                node.child_by_field_name("path"),
                node.child_by_field_name("alias"),
            ) {
                use_binding(
                    path,
                    source,
                    prefix,
                    Some(name_text(alias, source)),
                    bindings,
                );
            }
        }
        "identifier" | "scoped_identifier" | "crate" | "self" | "super" => {
            use_binding(node, source, prefix, None, bindings);
        }
        _ => {}
    }
}

fn use_binding(
    node: Node<'_>,
    source: &str,
    prefix: &[String],
    alias: Option<&str>,
    bindings: &mut Bindings,
) {
    let mut path = prefix.to_vec();
    let parts = path_parts(node, source);
    if prefix.is_empty() || !matches!(parts.as_slice(), [part] if part == "self") {
        path.extend(parts);
    }
    if let Some(name) = alias.or_else(|| path.last().map(String::as_str)) {
        bindings
            .names
            .entry(name.to_owned())
            .or_default()
            .push(Binding::Import(path));
    }
}

fn path_parts(node: Node<'_>, source: &str) -> NamePath {
    match node.kind() {
        "generic_type" => node
            .child_by_field_name("type")
            .map_or_else(NamePath::new, |ty| path_parts(ty, source)),
        "scoped_identifier" | "scoped_type_identifier" => {
            let name = node.child_by_field_name("name");
            let mut path = if let Some(parent) = node.child_by_field_name("path") {
                path_parts(parent, source)
            } else if source[node.byte_range()].starts_with("::") {
                vec![String::new()]
            } else {
                NamePath::new()
            };
            if let Some(name) = name {
                path.push(name_text(name, source).to_owned());
            }
            path
        }
        "identifier" | "type_identifier" | "crate" | "self" | "super" => {
            vec![name_text(node, source).to_owned()]
        }
        _ => NamePath::new(),
    }
}

fn module_symbol(path: NamePath) -> Symbols {
    Symbols::from([Symbol::Module(path)])
}

fn name_text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    source[node.byte_range()].trim_start_matches("r#")
}

fn in_boot(module: &[String]) -> bool {
    matches!(module, [root, boot, ..] if root == "ryframe" && boot == "boot")
}

fn source_module(file: &str) -> Option<NamePath> {
    let (package, source) =
        if let Some(source) = file.strip_prefix("crates/ryframe-application/src/") {
            (APPLICATION, source)
        } else {
            let source = file.strip_prefix("crates/ryframe/src/")?;
            if source != "lib.rs" && source != "boot.rs" && !source.starts_with("boot/") {
                return None;
            }
            ("ryframe", source)
        };
    let mut path = vec![package.to_owned()];
    if source != "lib.rs" {
        let source = source.strip_suffix(".rs")?;
        path.extend(
            source
                .strip_suffix("/mod")
                .unwrap_or(source)
                .split('/')
                .map(str::to_owned),
        );
    }
    Some(path)
}
