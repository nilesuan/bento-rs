use std::{
    any::type_name,
    borrow::Cow,
    cell::RefCell,
    collections::{BTreeSet, HashMap, HashSet, hash_map::Entry},
    marker::PhantomData,
    sync::Arc,
};

use access_api::{AccessMutation, AccessQuery};
use anyhow::ensure;
use async_graphql::{
    BatchRequest, BatchResponse, ContainerType, Context, ContextSelectionSet, EmptySubscription,
    MergedObject, Name, ObjectType, OutputType, Request, Response, Schema, ServerResult,
    Value as ConstValue, Variables,
    parser::{
        Positioned, parse_query,
        types::{
            Directive, ExecutableDocument, Field, FragmentDefinition, OperationType, Selection,
            SelectionSet,
        },
    },
    registry::{MetaType, MetaTypeId, Registry},
    resolver_utils::resolve_container,
};
use async_graphql_value::Value;
use audit_api::AuditQuery;
use features_api::{FeaturesMutation, FeaturesQuery};
use files_api::{FilesMutation, FilesQuery};
use identity_api::{IdentityMutation, IdentityQuery};
use jobs_api::{JobsMutation, JobsQuery};
use kernel::AppError;
use opentelemetry::{global, metrics::Meter};
use users_api::{UsersMutation, UsersQuery};

use crate::{
    Modules, NoFields,
    graphql_telemetry::{DoesNotParse, ObservedOperations},
    large_answers::MeasuredAnswers,
    module::List,
};

// The schema prints the comments of both roots, and their fields in this
// order, but for those of a module that is off. `P` holds those of the
// project's modules.

/// The GraphQL `Query` root: each module contributes its own fields.
#[derive(MergedObject)]
struct Query<P: ObjectType>(
    UsersQuery,
    P,
    Switched<FilesQuery>,
    FeaturesQuery,
    AccessQuery,
    IdentityQuery,
    JobsQuery,
    AuditQuery,
);

/// The GraphQL `Mutation` root: each module contributes its own fields.
#[derive(MergedObject)]
struct Mutation<P: ObjectType>(
    IdentityMutation,
    UsersMutation,
    P,
    Switched<FilesMutation>,
    FeaturesMutation,
    AccessMutation,
    JobsMutation,
);

/// The GraphQL schema of every module, whichever a project adds.
#[derive(Clone)]
pub struct AppSchema(Arc<dyn Execute>);

impl AppSchema {
    /// Runs one operation.
    pub async fn execute(&self, request: impl Into<Request> + Send) -> Response {
        self.0.execute(request.into()).await
    }

    /// Runs one operation, or a batch of them.
    pub async fn execute_batch(&self, batch: BatchRequest) -> BatchResponse {
        self.0.execute_batch(batch).await
    }

    /// The schema as text, in GraphQL's definition language.
    pub fn sdl(&self) -> String {
        self.0.sdl()
    }
}

/// What the server asks of a schema, whose type names each module's roots.
#[async_trait::async_trait]
trait Execute: Send + Sync {
    async fn execute(&self, request: Request) -> Response;
    async fn execute_batch(&self, batch: BatchRequest) -> BatchResponse;
    fn sdl(&self) -> String;
}

#[async_trait::async_trait]
impl<Q, M> Execute for Schema<Q, M, EmptySubscription>
where
    Q: ObjectType + 'static,
    M: ObjectType + 'static,
{
    async fn execute(&self, request: Request) -> Response {
        Self::execute(self, request).await
    }

    async fn execute_batch(&self, batch: BatchRequest) -> BatchResponse {
        Self::execute_batch(self, batch).await
    }

    fn sdl(&self) -> String {
        Self::sdl(self)
    }
}

/// The most operations one `POST /graphql` may hold. Each runs within the
/// depth and complexity limits below, so a batch multiplies them.
pub const MAX_BATCH: usize = 10;

/// The most one `POST /graphql` may hold, across its batch, counted as
/// async-graphql checks and runs it: each field, fragment spread, inline
/// fragment, argument, directive and value counts one, and a string one more
/// for each KiB in it. A fragment counts where it is defined and at each
/// place it is spread, a variable at each place it is used.
///
/// async-graphql checks a query before the limits below can refuse it, and
/// some of its checks take far longer than the query is long: they repeat a
/// fragment at each place it is spread, copy a variable at each place it is
/// used, and compare the arguments of fields that share a name in pairs. A
/// query of a few hundred bytes could keep a core busy for minutes, or use
/// up the memory. Within this limit and [`MAX_CONFLICTS`], what each check
/// costs grows no faster than the query, and a query that the complexity
/// limit lets run holds far less.
pub const MAX_QUERY_SIZE: u64 = 10_000;

/// The most fields of `Query` and `Mutation` that one `POST /graphql` may
/// ask for, across its batch, each alias counted. Each runs a use case, which
/// reads a store at least once, so without this a request within the limits
/// below could run as many database queries as thousands of REST calls.
/// `__typename` reads nothing, and is not counted.
pub const MAX_ROOT_FIELDS: u64 = 50;

/// How deep a query may nest: braces, brackets and parentheses in its text,
/// and selections once each fragment is expanded where it is spread.
/// async-graphql's parser, and its checks, go one call deeper for each
/// level, so a deeper query could overflow the stack and abort the server.
/// Its own limits let fewer levels run.
pub const MAX_NESTING: usize = 64;

/// The longest name or number a query may hold, in bytes. async-graphql
/// copies the names of fields that conflict into each error it reports, so
/// one long name could fill a response.
pub const MAX_NAME_BYTES: usize = 1024;

/// The most conflicts between fields one `POST /graphql` may hold, across
/// its batch, counted as async-graphql's `OverlappingFieldsCanBeMerged`
/// finds them. In each selection set, with the fields of the fragments in
/// it, a field that an earlier one shares its response key with, under the
/// same type condition, conflicts once if its name differs, once if the
/// number of its arguments does, and once for each argument of the earlier
/// field that it lacks or gives another value. async-graphql reports each in
/// an error of its own, and a request within the other limits could hold
/// millions: valid queries hold none.
pub const MAX_CONFLICTS: u64 = 100;

/// Reads the body of `POST /graphql`: one operation, or a batch of up to
/// [`MAX_BATCH`], as JSON. Multipart is not read: no field takes a file.
/// Each query is parsed here, once, and the request refused if it is larger
/// than [`MAX_QUERY_SIZE`], nests deeper than [`MAX_NESTING`], holds a name
/// longer than [`MAX_NAME_BYTES`] or a block string it never closes, or if
/// it asks for more than [`MAX_ROOT_FIELDS`] or holds more than
/// [`MAX_CONFLICTS`].
///
/// The caller has already limited the body's size, as `web::Bytes` does.
pub async fn read_operations(body: &[u8]) -> Result<BatchRequest, AppError> {
    let mut operations = async_graphql::http::receive_batch_json(body)
        .await
        .map_err(|err| AppError::validation("request.invalid_body", err.to_string()))?;
    if let BatchRequest::Batch(batch) = &operations
        && batch.len() > MAX_BATCH
    {
        return Err(AppError::too_large(
            "graphql.batch_too_long",
            format!("a batch may hold up to {MAX_BATCH} operations"),
        ));
    }
    let mut nodes: u64 = 0;
    let mut root_fields: u64 = 0;
    let mut conflicts: u64 = 0;
    for request in operations.iter_mut() {
        scan(&request.query).map_err(unreadable)?;
        // A query that does not parse is left to async-graphql, which says
        // why. One that does is handed over, so it is not parsed again.
        let Ok(document) = parse_query(&request.query) else {
            request.data.insert(DoesNotParse);
            continue;
        };
        let size = measure(
            &document,
            &request.variables,
            request.operation_name.as_deref(),
        )
        .ok_or_else(query_too_large)?;
        nodes = nodes.saturating_add(size.nodes);
        root_fields = root_fields.saturating_add(size.root_fields);
        if nodes > MAX_QUERY_SIZE {
            return Err(query_too_large());
        }
        // Only once its size is known: the count compares fields in pairs.
        let budget = MAX_CONFLICTS.saturating_sub(conflicts);
        conflicts += count_conflicts(&document, budget).ok_or_else(too_many_conflicts)?;
        request.set_parsed_query(document);
    }
    if root_fields > MAX_ROOT_FIELDS {
        return Err(AppError::too_large(
            "graphql.too_many_fields",
            format!("a request may ask for up to {MAX_ROOT_FIELDS} fields of Query and Mutation"),
        ));
    }
    Ok(operations)
}

/// Whether one of `operations` defines a mutation, so that the request may
/// write, whichever operation it names: a cheap rule that errs toward a
/// write, for reading one's own writes (ADR 0087). A query that does not
/// parse writes nothing: async-graphql refuses it.
pub fn holds_mutation(operations: &mut BatchRequest) -> bool {
    operations.iter_mut().any(|request| {
        request.parsed_query().is_ok_and(|document| {
            document
                .operations
                .iter()
                .any(|(_, operation)| matches!(operation.node.ty, OperationType::Mutation))
        })
    })
}

fn query_too_large() -> AppError {
    AppError::too_large(
        "graphql.query_too_large",
        format!(
            "a request may hold up to {MAX_QUERY_SIZE} fields, fragments, arguments, directives \
             and values, counting a fragment at each place it is spread and a variable at each \
             place it is used, nest up to {MAX_NESTING} deep, and spread no fragment inside itself"
        ),
    )
}

fn unreadable(why: Unreadable) -> AppError {
    match why {
        Unreadable::TooDeep => query_too_large(),
        Unreadable::LongName => AppError::too_large(
            "graphql.query_too_large",
            format!("a name or number in a query may be up to {MAX_NAME_BYTES} bytes long"),
        ),
        Unreadable::OpenBlockString => AppError::validation(
            "request.invalid_body",
            "the query opens a block string, \"\"\", that it never closes",
        ),
    }
}

fn too_many_conflicts() -> AppError {
    AppError::too_large(
        "graphql.query_too_large",
        format!(
            "fields that share a name in a selection set may differ in name or arguments up to \
             {MAX_CONFLICTS} times in a request: async-graphql reports each"
        ),
    )
}

/// Why a query is refused before it is parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unreadable {
    /// Braces, brackets or parentheses nest deeper than [`MAX_NESTING`].
    TooDeep,
    /// A name or number is longer than [`MAX_NAME_BYTES`].
    LongName,
    /// A block string is never closed.
    OpenBlockString,
}

/// Reads `query` as GraphQL's lexer does, before async-graphql's parser
/// does, and refuses what that parser would read unsafely: braces, brackets
/// and parentheses that nest deeper than [`MAX_NESTING`] outside strings and
/// comments, a name or number longer than [`MAX_NAME_BYTES`], and a block
/// string that is never closed. GraphQL's grammar refuses that last one, but
/// the parser reads its `"""` as an empty string and the start of another,
/// so it would nest what this reads as a string. It would also look for the
/// end of each such block string as far as the end of the query, which takes
/// time in the square of the query's length.
fn scan(query: &str) -> Result<(), Unreadable> {
    let bytes = query.as_bytes();
    let rest = |at: usize| bytes.get(at..).unwrap_or_default();
    let mut depth: usize = 0;
    let mut name: usize = 0;
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        at += 1;
        if byte == b'_' || byte.is_ascii_alphanumeric() {
            name += 1;
            if name > MAX_NAME_BYTES {
                return Err(Unreadable::LongName);
            }
            continue;
        }
        name = 0;
        match byte {
            b'{' | b'[' | b'(' => {
                depth += 1;
                if depth > MAX_NESTING {
                    return Err(Unreadable::TooDeep);
                }
            }
            b'}' | b']' | b')' => depth = depth.saturating_sub(1),
            // A comment runs to the end of its line.
            b'#' => {
                while bytes.get(at).is_some_and(|&b| b != b'\n' && b != b'\r') {
                    at += 1;
                }
            }
            // A block string runs to the next `"""` that `\` does not escape.
            b'"' if rest(at).starts_with(b"\"\"") => {
                at += 2;
                loop {
                    let text = rest(at);
                    if text.is_empty() {
                        return Err(Unreadable::OpenBlockString);
                    } else if text.starts_with(b"\\\"\"\"") {
                        at += 4;
                    } else if text.starts_with(b"\"\"\"") {
                        at += 3;
                        break;
                    } else {
                        at += 1;
                    }
                }
            }
            // A string runs to the next `"` that `\` does not escape, on its line.
            b'"' => {
                while let Some(&b) = bytes.get(at) {
                    at += 1;
                    match b {
                        b'\\' => at += 1,
                        b'"' | b'\n' | b'\r' => break,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// What a query costs before it runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Size {
    /// What it holds, counted as [`MAX_QUERY_SIZE`] says.
    nodes: u64,
    /// The fields of `Query` and `Mutation` it asks for, other than
    /// `__typename`. For a selection set, those at its own level.
    root_fields: u64,
    /// How many levels below its own the deepest selection set is.
    height: usize,
}

/// Measures `document`, as [`MAX_QUERY_SIZE`] counts: every operation and
/// every fragment, each fragment measured once however often it is spread.
/// Only the operation that runs counts its root fields: the one named, or
/// each when none is. `None` when the document is larger, nests deeper than
/// [`MAX_NESTING`], or spreads a fragment inside itself.
fn measure(
    document: &ExecutableDocument,
    variables: &Variables,
    operation: Option<&str>,
) -> Option<Size> {
    let mut walk = Walk {
        fragments: &document.fragments,
        variables,
        fragment_sizes: HashMap::new(),
        variable_sizes: HashMap::new(),
        open: HashSet::new(),
    };
    let mut total = Size::default();
    for (name, definition) in document.operations.iter() {
        let definition = &definition.node;
        let size = walk.set(&definition.selection_set.node, 0)?;
        let mut nodes = size
            .nodes
            .saturating_add(walk.directives(&definition.directives)?);
        for variable in &definition.variable_definitions {
            let variable = &variable.node;
            let default = match &variable.default_value {
                Some(value) => constant_size(&value.node)?,
                None => 0,
            };
            nodes = nodes
                .saturating_add(1)
                .saturating_add(walk.directives(&variable.directives)?)
                .saturating_add(default);
        }
        total.nodes = total.nodes.saturating_add(nodes);
        if operation.is_none_or(|wanted| name.is_some_and(|name| name.as_str() == wanted)) {
            total.root_fields = total.root_fields.saturating_add(size.root_fields);
        }
        if total.nodes > MAX_QUERY_SIZE {
            return None;
        }
    }
    // async-graphql checks each fragment where it is defined too, even one
    // that no operation spreads.
    for name in document.fragments.keys() {
        total.nodes = total.nodes.saturating_add(walk.fragment(name, 0)?.nodes);
        if total.nodes > MAX_QUERY_SIZE {
            return None;
        }
    }
    Some(total)
}

struct Walk<'a> {
    fragments: &'a HashMap<Name, Positioned<FragmentDefinition>>,
    variables: &'a Variables,
    /// The size of each fragment measured so far.
    fragment_sizes: HashMap<&'a Name, Size>,
    /// The size of each variable's value measured so far.
    variable_sizes: HashMap<&'a Name, u64>,
    /// The fragments being measured, to find one spread inside itself.
    open: HashSet<&'a Name>,
}

impl<'a> Walk<'a> {
    /// The size of `set`, whose selections are `depth` levels deep.
    fn set(&mut self, set: &'a SelectionSet, depth: usize) -> Option<Size> {
        if depth > MAX_NESTING {
            return None;
        }
        let mut size = Size::default();
        for selection in &set.items {
            let part = match &selection.node {
                Selection::Field(field) => {
                    let field = &field.node;
                    let mut part = Size {
                        nodes: self
                            .arguments(&field.arguments)?
                            .saturating_add(self.directives(&field.directives)?)
                            .saturating_add(1),
                        root_fields: u64::from(field.name.node.as_str() != "__typename"),
                        height: 0,
                    };
                    if !field.selection_set.node.items.is_empty() {
                        let below = self.set(&field.selection_set.node, depth + 1)?;
                        part.nodes = part.nodes.saturating_add(below.nodes);
                        part.height = below.height + 1;
                    }
                    part
                }
                Selection::FragmentSpread(spread) => {
                    let spread = &spread.node;
                    let below = self.fragment(&spread.fragment_name.node, depth + 1)?;
                    Size {
                        nodes: self
                            .directives(&spread.directives)?
                            .saturating_add(below.nodes)
                            .saturating_add(1),
                        root_fields: below.root_fields,
                        height: below.height + 1,
                    }
                }
                Selection::InlineFragment(inline) => {
                    let inline = &inline.node;
                    let below = self.set(&inline.selection_set.node, depth + 1)?;
                    Size {
                        nodes: self
                            .directives(&inline.directives)?
                            .saturating_add(below.nodes)
                            .saturating_add(1),
                        root_fields: below.root_fields,
                        height: below.height + 1,
                    }
                }
            };
            size.nodes = size.nodes.saturating_add(part.nodes);
            size.root_fields = size.root_fields.saturating_add(part.root_fields);
            size.height = size.height.max(part.height);
            if size.nodes > MAX_QUERY_SIZE {
                return None;
            }
        }
        Some(size)
    }

    /// The size of the fragment `name`, whose selections are `depth` levels
    /// deep where it is spread.
    fn fragment(&mut self, name: &'a Name, depth: usize) -> Option<Size> {
        if let Some(size) = self.fragment_sizes.get(name) {
            return (depth + size.height <= MAX_NESTING).then_some(*size);
        }
        // A spread of a fragment the document lacks is left to async-graphql.
        let Some(fragment) = self.fragments.get(name) else {
            return Some(Size::default());
        };
        if !self.open.insert(name) {
            return None;
        }
        let fragment = &fragment.node;
        let mut size = self.set(&fragment.selection_set.node, depth)?;
        size.nodes = size
            .nodes
            .saturating_add(self.directives(&fragment.directives)?);
        self.open.remove(name);
        self.fragment_sizes.insert(name, size);
        Some(size)
    }

    fn arguments(&mut self, arguments: &'a [(Positioned<Name>, Positioned<Value>)]) -> Option<u64> {
        let mut nodes: u64 = 0;
        for (_, value) in arguments {
            nodes = nodes
                .saturating_add(self.value(&value.node)?)
                .saturating_add(1);
            if nodes > MAX_QUERY_SIZE {
                return None;
            }
        }
        Some(nodes)
    }

    fn directives(&mut self, directives: &'a [Positioned<Directive>]) -> Option<u64> {
        let mut nodes: u64 = 0;
        for directive in directives {
            nodes = nodes
                .saturating_add(self.arguments(&directive.node.arguments)?)
                .saturating_add(1);
            if nodes > MAX_QUERY_SIZE {
                return None;
            }
        }
        Some(nodes)
    }

    fn value(&mut self, value: &'a Value) -> Option<u64> {
        let items: Box<dyn Iterator<Item = &'a Value>> = match value {
            Value::Variable(name) => return self.variable(name),
            Value::String(text) => return Some(text_size(text.len())),
            Value::Binary(bytes) => return Some(text_size(bytes.len())),
            Value::List(items) => Box::new(items.iter()),
            Value::Object(fields) => Box::new(fields.values()),
            Value::Null | Value::Number(_) | Value::Boolean(_) | Value::Enum(_) => return Some(1),
        };
        let mut nodes: u64 = 1;
        for item in items {
            nodes = nodes.saturating_add(self.value(item)?);
            if nodes > MAX_QUERY_SIZE {
                return None;
            }
        }
        Some(nodes)
    }

    /// The size of the variable `name`'s value, counted at each use.
    fn variable(&mut self, name: &'a Name) -> Option<u64> {
        if let Some(nodes) = self.variable_sizes.get(name) {
            return Some(*nodes);
        }
        // A variable the request lacks is left to async-graphql.
        let nodes = match self.variables.get(name) {
            Some(value) => constant_size(value)?,
            None => 1,
        };
        self.variable_sizes.insert(name, nodes);
        Some(nodes)
    }
}

/// Counts the conflicts in `document`, as [`MAX_CONFLICTS`] says, in each
/// of its selection sets and of its fragments' where they are defined, as
/// async-graphql checks them. `None` once there are more than `limit`.
fn count_conflicts(document: &ExecutableDocument, limit: u64) -> Option<u64> {
    let mut conflicts = Conflicts {
        fragments: &document.fragments,
        found: 0,
        limit,
    };
    for (_, operation) in document.operations.iter() {
        conflicts.within(&operation.node.selection_set.node)?;
    }
    for fragment in document.fragments.values() {
        conflicts.within(&fragment.node.selection_set.node)?;
    }
    Some(conflicts.found)
}

/// A field's response key, under the type condition it was found under.
type Key<'a> = (Option<&'a str>, &'a str);

struct Conflicts<'a> {
    fragments: &'a HashMap<Name, Positioned<FragmentDefinition>>,
    found: u64,
    limit: u64,
}

impl<'a> Conflicts<'a> {
    /// Counts the conflicts in `set`, then in each selection set inside it,
    /// as async-graphql checks each. The fragments it spreads count at its
    /// level, and inside, where they are defined.
    fn within(&mut self, set: &'a SelectionSet) -> Option<()> {
        self.level(set, None, &mut HashMap::new(), &mut HashSet::new())?;
        for selection in &set.items {
            match &selection.node {
                Selection::Field(field) => self.within(&field.node.selection_set.node)?,
                Selection::InlineFragment(inline) => {
                    self.within(&inline.node.selection_set.node)?;
                }
                Selection::FragmentSpread(_) => {}
            }
        }
        Some(())
    }

    /// Compares each field at the level of `set`, and of the fragments in
    /// it, each spread once, with the first that has its key.
    fn level(
        &mut self,
        set: &'a SelectionSet,
        on: Option<&'a str>,
        first: &mut HashMap<Key<'a>, &'a Field>,
        spread: &mut HashSet<&'a str>,
    ) -> Option<()> {
        for selection in &set.items {
            match &selection.node {
                Selection::Field(field) => {
                    let field = &field.node;
                    let key = field.alias.as_ref().unwrap_or(&field.name).node.as_str();
                    match first.entry((on, key)) {
                        Entry::Vacant(entry) => {
                            entry.insert(field);
                        }
                        Entry::Occupied(entry) => self.compare(entry.get(), field)?,
                    }
                }
                Selection::InlineFragment(inline) => {
                    let inline = &inline.node;
                    let on = inline
                        .type_condition
                        .as_ref()
                        .map(|condition| condition.node.on.node.as_str());
                    self.level(&inline.selection_set.node, on, first, spread)?;
                }
                Selection::FragmentSpread(fragment_spread) => {
                    let name = fragment_spread.node.fragment_name.node.as_str();
                    if let Some(fragment) = self.fragments.get(name)
                        && spread.insert(name)
                    {
                        let fragment = &fragment.node;
                        let on = Some(fragment.type_condition.node.on.node.as_str());
                        self.level(&fragment.selection_set.node, on, first, spread)?;
                    }
                }
            }
        }
        Some(())
    }

    /// Counts the conflicts of `later` with `earlier`, which has its key.
    fn compare(&mut self, earlier: &Field, later: &Field) -> Option<()> {
        let mut found = u64::from(earlier.name.node != later.name.node)
            + u64::from(earlier.arguments.len() != later.arguments.len());
        for (name, value) in &earlier.arguments {
            if later.get_argument(&name.node) != Some(value) {
                found += 1;
            }
        }
        self.found = self.found.saturating_add(found);
        (self.found <= self.limit).then_some(())
    }
}

/// The size of a value without variables, as [`Walk::value`] counts one.
fn constant_size(value: &ConstValue) -> Option<u64> {
    let items: Box<dyn Iterator<Item = &ConstValue>> = match value {
        ConstValue::String(text) => return Some(text_size(text.len())),
        ConstValue::Binary(bytes) => return Some(text_size(bytes.len())),
        ConstValue::List(items) => Box::new(items.iter()),
        ConstValue::Object(fields) => Box::new(fields.values()),
        ConstValue::Null | ConstValue::Number(_) | ConstValue::Boolean(_) | ConstValue::Enum(_) => {
            return Some(1);
        }
    };
    let mut nodes: u64 = 1;
    for item in items {
        nodes = nodes.saturating_add(constant_size(item)?);
        if nodes > MAX_QUERY_SIZE {
            return None;
        }
    }
    Some(nodes)
}

/// A string counts one, and one more for each KiB in it: async-graphql
/// copies a variable's value at each place it is used.
fn text_size(len: usize) -> u64 {
    u64::try_from(len / 1024).map_or(u64::MAX, |kib| kib.saturating_add(1))
}

/// Builds the schema. Field names are unique across modules
/// ([`check_fields`]).
///
/// Resolvers find the caller with `web::graphql_actor`: the `/graphql`
/// handler in `app.rs` adds it to every request's data.
///
/// With `introspection` off (`APP_GRAPHQL_INTROSPECTION`, off by default),
/// `__schema` and `__type` answer `null`, and the error of a field or an
/// argument that a type lacks suggests no name, so that a caller cannot read
/// the schema from the API. The types are the same either way, and so is
/// [`AppSchema::sdl`].
///
/// Each operation gets a span, and a point in
/// `api.graphql.operation.duration` ([`ObservedOperations`]).
///
/// `server/schema.graphql` is a snapshot of the result. A test fails when
/// they differ; see `server/tests/api/schema.rs`.
pub fn build_schema(modules: &Modules, introspection: bool) -> AppSchema {
    build_schema_with(
        modules,
        introspection,
        &global::meter(env!("CARGO_CRATE_NAME")),
    )
}

/// [`build_schema`], which measures its operations with `meter`.
pub(crate) fn build_schema_with(
    modules: &Modules,
    introspection: bool,
    meter: &Meter,
) -> AppSchema {
    (modules.plugged.schema)(modules, introspection, meter)
}

/// The names of the fields that a module gives `Query` and `Mutation`.
pub(crate) struct FieldNames {
    query: Vec<String>,
    mutation: Vec<String>,
}

impl FieldNames {
    pub fn of<Q: ObjectType, M: ObjectType>() -> Self {
        Self {
            query: names::<Q>(),
            mutation: names::<M>(),
        }
    }
}

fn names<T: ObjectType>() -> Vec<String> {
    match Registry::default().create_fake_output_type::<T>() {
        MetaType::Object { fields, .. } => fields.into_keys().collect(),
        _ => Vec::new(),
    }
}

/// Fails when one of the project's modules gives `Query` or `Mutation` a
/// field that another module gives too, the framework's included.
/// async-graphql would answer with one of the two, and never say so.
pub(crate) fn check_fields(project: &[(&'static str, FieldNames)]) -> anyhow::Result<()> {
    let own = FieldNames::of::<Query<NoFields>, Mutation<NoFields>>();
    let mut queries: BTreeSet<&String> = own.query.iter().collect();
    let mut mutations: BTreeSet<&String> = own.mutation.iter().collect();
    for (module, fields) in project {
        for (root, given, taken) in [
            ("Query", &fields.query, &mut queries),
            ("Mutation", &fields.mutation, &mut mutations),
        ] {
            for field in given {
                ensure!(
                    taken.insert(field),
                    "the {module} module gives GraphQL's {root} the field {field}, which another \
                     module gives it already: call one of them something else"
                );
            }
        }
    }
    Ok(())
}

/// What a module gives one of the roots, whatever its type.
#[async_trait::async_trait]
pub(crate) trait Fields: Send + Sync {
    /// What the field that `ctx` is for answers, if it is one of these.
    async fn field(&self, ctx: &Context<'_>) -> ServerResult<Option<ConstValue>>;

    /// The entity that `params` name, for a gateway that joins schemas, if
    /// one of these finds it.
    async fn entity(
        &self,
        ctx: &Context<'_>,
        params: &ConstValue,
    ) -> ServerResult<Option<ConstValue>>;
}

#[async_trait::async_trait]
impl<T: ObjectType> Fields for T {
    async fn field(&self, ctx: &Context<'_>) -> ServerResult<Option<ConstValue>> {
        self.resolve_field(ctx).await
    }

    async fn entity(
        &self,
        ctx: &Context<'_>,
        params: &ConstValue,
    ) -> ServerResult<Option<ConstValue>> {
        self.find_entity(ctx, params).await
    }
}

/// What a schema leaves out: the fields of the modules that are off, and the
/// types that only those need (ADR 0170).
#[derive(Clone, Default)]
struct LeftOut {
    /// Whether the files module is off.
    files: bool,
    /// The places, in the project's list, of those of its modules that are.
    project: Vec<usize>,
}

thread_local! {
    /// What the schema that this thread is building leaves out. async-graphql
    /// asks the roots' types for their fields, not their values, and a type
    /// cannot tell what is off.
    static LEFT_OUT: RefCell<LeftOut> = RefCell::default();
}

impl LeftOut {
    /// Runs `build`, which makes a schema without these. async-graphql asks
    /// for the fields within `Schema::build`, on the thread that calls it.
    fn of<T>(self, build: impl FnOnce() -> T) -> T {
        LEFT_OUT.set(self);
        let built = build();
        LEFT_OUT.take();
        built
    }
}

/// What the files module, the only one of the framework's own that has a
/// switch, gives one of the roots: nothing, while it is off.
struct Switched<T>(Option<T>);

impl<T: ObjectType> ContainerType for Switched<T> {
    async fn resolve_field(&self, ctx: &Context<'_>) -> ServerResult<Option<ConstValue>> {
        match &self.0 {
            Some(module) => module.resolve_field(ctx).await,
            None => Ok(None),
        }
    }

    async fn find_entity(
        &self,
        ctx: &Context<'_>,
        params: &ConstValue,
    ) -> ServerResult<Option<ConstValue>> {
        match &self.0 {
            Some(module) => module.find_entity(ctx, params).await,
            None => Ok(None),
        }
    }
}

impl<T: ObjectType> OutputType for Switched<T> {
    /// The schema does not show it, since its fields are the roots' own. No
    /// type of a module's can be called this.
    fn type_name() -> Cow<'static, str> {
        Cow::Owned(format!("the switched {}", T::type_name()))
    }

    fn create_type_info(registry: &mut Registry) -> String {
        registry.create_output_type::<Self, _>(MetaTypeId::Object, |registry| {
            let mut module = if LEFT_OUT.with_borrow(|left_out| left_out.files) {
                registry.create_fake_output_type::<NoFields>()
            } else {
                registry.create_fake_output_type::<T>()
            };
            rename::<Self>(&mut module);
            module
        })
    }

    async fn resolve(
        &self,
        ctx: &ContextSelectionSet<'_>,
        _: &Positioned<Field>,
    ) -> ServerResult<ConstValue> {
        resolve_container(ctx, self).await
    }
}

impl<T: ObjectType> ObjectType for Switched<T> {}

/// Has `object`, the type of another, be `T`'s.
fn rename<T: OutputType>(object: &mut MetaType) {
    if let MetaType::Object {
        name,
        rust_typename,
        ..
    } = object
    {
        *name = T::type_name().into_owned();
        *rust_typename = Some(type_name::<T>());
    }
}

/// What the modules in a project's list `L` give one of the roots:
/// `Mutation`, or else `Query`.
///
/// It is what `MergedObject` would make of them, but flat. That one puts each
/// module inside the next, and its futures and calls with it: rustc gives up
/// on ten modules so nested, and 25 would take a thread's whole stack.
struct ProjectFields<L, const MUTATION: bool> {
    /// Those that are on.
    modules: Vec<Arc<dyn Fields>>,
    list: PhantomData<fn() -> L>,
}

impl<L, const MUTATION: bool> ProjectFields<L, MUTATION> {
    fn new(modules: &[Arc<dyn Fields>]) -> Self {
        Self {
            modules: modules.to_vec(),
            list: PhantomData,
        }
    }
}

impl<L: List, const MUTATION: bool> ContainerType for ProjectFields<L, MUTATION> {
    async fn resolve_field(&self, ctx: &Context<'_>) -> ServerResult<Option<ConstValue>> {
        for module in &self.modules {
            if let Some(value) = module.field(ctx).await? {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    async fn find_entity(
        &self,
        ctx: &Context<'_>,
        params: &ConstValue,
    ) -> ServerResult<Option<ConstValue>> {
        for module in &self.modules {
            if let Some(entity) = module.entity(ctx, params).await? {
                return Ok(Some(entity));
            }
        }
        Ok(None)
    }
}

impl<L: List, const MUTATION: bool> OutputType for ProjectFields<L, MUTATION> {
    /// The schema does not show it, since its fields are the roots' own. No
    /// type of a module's can be called this.
    fn type_name() -> Cow<'static, str> {
        Cow::Borrowed(if MUTATION {
            "the project's Mutation"
        } else {
            "the project's Query"
        })
    }

    /// Only the modules' fields count. What a module says of its whole
    /// object, such as how long an answer may be cached, does not: every
    /// answer of `/graphql` is `no-store`.
    fn create_type_info(registry: &mut Registry) -> String {
        registry.create_output_type::<Self, _>(MetaTypeId::Object, |registry| {
            let off = LEFT_OUT.with_borrow(|left_out| left_out.project.clone());
            let mut project = registry.create_fake_output_type::<NoFields>();
            rename::<Self>(&mut project);
            if let MetaType::Object { fields, .. } = &mut project {
                let modules = L::types().into_iter().enumerate();
                for (_, types) in modules.filter(|(place, _)| !off.contains(place)) {
                    let describe = if MUTATION {
                        types.mutation
                    } else {
                        types.query
                    };
                    if let MetaType::Object { fields: given, .. } = describe(registry) {
                        fields.extend(given);
                    }
                }
            }
            project
        })
    }

    async fn resolve(
        &self,
        ctx: &ContextSelectionSet<'_>,
        _: &Positioned<Field>,
    ) -> ServerResult<ConstValue> {
        resolve_container(ctx, self).await
    }
}

impl<L: List, const MUTATION: bool> ObjectType for ProjectFields<L, MUTATION> {}

/// Makes the schema of a program: [`schema_of`] its list of modules.
pub(crate) type BuildSchema = fn(&Modules, bool, &Meter) -> AppSchema;

/// [`build_schema_with`], for a project whose list of modules is `L`.
pub(crate) fn schema_of<L: List>(
    modules: &Modules,
    introspection: bool,
    meter: &Meter,
) -> AppSchema {
    let query = Query(
        UsersQuery::new(modules.users.clone()),
        ProjectFields::<L, false>::new(&modules.plugged.queries),
        Switched(modules.files.clone().map(FilesQuery::new)),
        FeaturesQuery::new(modules.features.clone()),
        AccessQuery::new(modules.access.clone()),
        IdentityQuery::new(modules.identity.clone()),
        JobsQuery::new(modules.jobs.clone()),
        AuditQuery::new(modules.audit.clone()),
    );
    let mutation = Mutation(
        IdentityMutation::new(modules.identity.clone()),
        UsersMutation::new(modules.users.clone()),
        ProjectFields::<L, true>::new(&modules.plugged.mutations),
        Switched(modules.files.clone().map(FilesMutation::new)),
        FeaturesMutation::new(modules.features.clone()),
        AccessMutation::new(modules.access.clone()),
        JobsMutation::new(modules.jobs.clone()),
    );
    let left_out = LeftOut {
        files: modules.files.is_none(),
        project: modules.plugged.off.clone(),
    };
    let schema = left_out
        .of(|| Schema::build(query, mutation, EmptySubscription))
        // Cheap protection against abusive queries. Raise them, or MAX_BATCH,
        // when a real client needs more.
        .limit_depth(10)
        .limit_complexity(1_000)
        .extension(ObservedOperations::new(meter))
        .extension(MeasuredAnswers)
        .extension(web::NullableIntPropagation);
    AppSchema(Arc::new(if introspection {
        schema.finish()
    } else {
        schema
            .disable_introspection()
            .disable_suggestions()
            .finish()
    }))
}

#[cfg(test)]
mod tests {
    use std::any::TypeId;

    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn a_query_that_does_not_parse_is_said_to_be_one() {
        for (query, parses) in [("{ __typename }", true), ("{ __typename", false)] {
            let body = json!({ "query": query }).to_string();

            let mut operations = read_operations(body.as_bytes()).await.unwrap();

            let request = operations.iter_mut().next().unwrap();
            let marked = request.data.contains_key(&TypeId::of::<DoesNotParse>());
            assert_eq!(marked, !parses, "{query}");
        }
    }

    fn size(query: &str) -> Option<Size> {
        size_with(query, Variables::default(), None)
    }

    fn size_with(query: &str, variables: Variables, operation: Option<&str>) -> Option<Size> {
        let document = parse_query(query).expect("the query parses");
        measure(&document, &variables, operation)
    }

    fn nodes_and_root_fields(size: Option<Size>) -> Option<(u64, u64)> {
        size.map(|size| (size.nodes, size.root_fields))
    }

    #[test]
    fn a_request_may_write_when_one_of_its_documents_defines_a_mutation() {
        let mutates = |queries: &[&str]| {
            let mut requests: Vec<_> = queries
                .iter()
                .map(|query| async_graphql::Request::new(*query))
                .collect();
            let mut operations = match requests.len() {
                1 => BatchRequest::Single(requests.remove(0)),
                _ => BatchRequest::Batch(requests),
            };
            holds_mutation(&mut operations)
        };

        assert!(!mutates(&["{ me { id } }"]));
        assert!(!mutates(&["query Orders { orders { totalCount } }"]));
        assert!(mutates(&["mutation { signOut }"]));
        assert!(mutates(&["mutation Out { signOut }"]));
        // Whichever operation it names: the rule errs toward a write.
        assert!(mutates(&[
            "query Me { me { id } } mutation Out { signOut }"
        ]));
        assert!(mutates(&["{ me { id } }", "mutation { signOut }"]));
        assert!(!mutates(&[
            "{ me { id } }",
            "query { orders { totalCount } }"
        ]));
        // Refused before it runs, so it writes nothing.
        assert!(!mutates(&["mutation {"]));
    }

    /// `fragment f0` spreads `f1`, which spreads `f2`, and so on to `f{n}`,
    /// each spreading the next `spreads` times; `{ __typename }` runs.
    fn chain(n: usize, spreads: usize) -> String {
        let mut query = String::from("{ __typename }\n");
        for i in 0..n {
            let next = format!(" ...f{}", i + 1).repeat(spreads);
            query += &format!("fragment f{i} on Query {{ a{next} }}\n");
        }
        query + &format!("fragment f{n} on Query {{ a }}")
    }

    #[test]
    fn nesting_is_counted_outside_strings_and_comments() {
        let deepest = "[".repeat(MAX_NESTING);
        let brackets = "[[[[".repeat(20);

        assert_eq!(scan(&deepest), Ok(()));
        assert_eq!(scan(&format!("{deepest}{{")), Err(Unreadable::TooDeep));
        assert_eq!(scan(&format!("{deepest}]]{{(")), Ok(()));
        assert_eq!(
            scan(&format!(r#"{{ a(x: "{brackets} \" {brackets}") }}"#)),
            Ok(())
        );
        assert_eq!(
            scan(&format!(r#"{{ a(x: """{brackets} \""" {brackets}""") }}"#)),
            Ok(())
        );
        assert_eq!(
            scan(&format!("{{ # {brackets}\" {brackets}\n a }}")),
            Ok(())
        );
        assert_eq!(
            scan(&format!("# a comment\n{deepest}[")),
            Err(Unreadable::TooDeep)
        );
    }

    #[test]
    fn a_block_string_left_open_is_refused() {
        assert_eq!(scan(r#"{ a(x: """text""") }"#), Ok(()));
        assert_eq!(scan(r#"{ a(x: """a \""" b""") }"#), Ok(()));
        assert_eq!(scan(r#"{ a(x: "\"\"\"") }"#), Ok(()));
        assert_eq!(scan("# \"\"\"\n{ a }"), Ok(()));
        // async-graphql's parser reads `"""a"` as two strings, then the list.
        assert_eq!(
            scan(r#"{ a(x: ["""a" [[1]] ]) }"#),
            Err(Unreadable::OpenBlockString)
        );
        // The escape `\"""` closes nothing: no string here ends.
        assert_eq!(
            scan(&r#""""x\\""#.repeat(3)),
            Err(Unreadable::OpenBlockString)
        );
    }

    #[test]
    fn names_and_numbers_are_limited_in_length() {
        let longest = "a".repeat(MAX_NAME_BYTES);
        let text = "a".repeat(2 * MAX_NAME_BYTES);

        assert_eq!(scan(&format!("{{ {longest} }}")), Ok(()));
        assert_eq!(
            scan(&format!("{{ {longest}b }}")),
            Err(Unreadable::LongName)
        );
        assert_eq!(
            scan(&format!("{{ a(x: 1{}) }}", "0".repeat(MAX_NAME_BYTES))),
            Err(Unreadable::LongName)
        );
        // Strings and comments hold no names.
        assert_eq!(scan(&format!(r#"{{ a(x: "{text}") }} # {text}"#)), Ok(()));
    }

    #[test]
    fn a_query_counts_its_fields_arguments_directives_and_values() {
        let query = "query($id: UUID!, $all: Boolean = true) {
            user(id: $id) { name @include(if: $all) tags(first: [1, 2]) }
        }";
        let variables = Variables::from_json(json!({ "id": "an id" }));

        // user and its argument, with the value of $id: 3; name, @include
        // and its argument, with $all, which the request lacks: 4; tags and
        // its argument, a list of two: 5; $id: 1; $all and its default: 2.
        assert_eq!(
            nodes_and_root_fields(size_with(query, variables, None)),
            Some((15, 1))
        );
    }

    #[test]
    fn a_fragment_counts_where_it_is_defined_and_wherever_it_is_spread() {
        let query = "{ ...F ...F ...F } fragment F on Query { a b }";

        // Each spread is one, and F's two fields: 9. F where it is defined: 2.
        assert_eq!(nodes_and_root_fields(size(query)), Some((11, 6)));
    }

    #[test]
    fn fragments_spread_again_and_again_are_refused_before_they_are_expanded() {
        let mut query = String::from("{ ...f0 }\n");
        for i in 0..30 {
            let next = i + 1;
            query += &format!("fragment f{i} on Query {{ ...f{next} ...f{next} ...f{next} }}\n");
        }
        query += "fragment f30 on Query { __typename }";

        // 3^30 selections: measured fragment by fragment, so at once.
        assert_eq!(size(&query), None);
        assert_eq!(
            size(&chain(30, 2)),
            None,
            "even where no operation spreads them"
        );
        assert!(size(&chain(8, 2)).is_some());
    }

    #[test]
    fn a_fragment_spread_inside_itself_is_refused() {
        assert_eq!(
            size("{ ...a } fragment a on Query { ...b } fragment b on Query { c ...a }"),
            None
        );
        assert_eq!(size("{ b } fragment a on Query { c ...a }"), None);
    }

    #[test]
    fn fragments_nest_only_so_deep_even_where_no_operation_spreads_them() {
        assert!(size(&chain(MAX_NESTING, 1)).is_some());
        assert_eq!(size(&chain(MAX_NESTING + 1, 1)), None);
    }

    #[test]
    fn a_variable_counts_its_value_at_each_use() {
        let list = Variables::from_json(json!({ "v": vec![0; 3_000] }));
        let uses = |n: usize| {
            let fields: Vec<String> = (0..n).map(|i| format!("a{i}: a(x: $v)")).collect();
            format!("query($v: [Int]) {{ {} }}", fields.join(" "))
        };

        // Each use is the field, its argument and the list's 3,001 values.
        assert_eq!(
            nodes_and_root_fields(size_with(&uses(3), list.clone(), None)),
            Some((3 * 3_003 + 1, 3))
        );
        assert_eq!(size_with(&uses(4), list, None), None);
    }

    #[test]
    fn a_string_counts_one_more_for_each_kib_in_it() {
        assert_eq!(text_size(0), 1);
        assert_eq!(text_size(1023), 1);
        assert_eq!(text_size(1024), 2);
        assert_eq!(text_size(100 * 1024), 101);
        let text = Variables::from_json(json!({ "v": "x".repeat(100 * 1024) }));
        let uses = |n: usize| {
            let fields: Vec<String> = (0..n).map(|i| format!("a{i}: a(x: $v)")).collect();
            format!("query($v: String) {{ {} }}", fields.join(" "))
        };

        assert!(size_with(&uses(90), text.clone(), None).is_some());
        assert_eq!(size_with(&uses(100), text, None), None);
    }

    #[test]
    fn root_fields_count_each_alias_and_each_field_a_fragment_spreads_at_the_root() {
        let query = "{
            a b: a ...F ... on Query { c } d { e f } __typename
        } fragment F on Query { g h }";

        // a, b, g, h, c and d: e and f are not at the root.
        assert_eq!(size(query).map(|size| size.root_fields), Some(6));
    }

    #[test]
    fn only_the_operation_that_runs_counts_its_root_fields() {
        let query = "query A { a b } query B { c }";
        let root_fields = |operation| {
            size_with(query, Variables::default(), operation).map(|size| size.root_fields)
        };

        assert_eq!(root_fields(Some("B")), Some(1));
        assert_eq!(root_fields(Some("C")), Some(0));
        assert_eq!(root_fields(None), Some(3));
    }

    /// A schema to count async-graphql's conflicts against.
    struct Probe;

    #[async_graphql::Object]
    impl Probe {
        async fn a(&self, x: Option<i32>, y: Option<i32>) -> i32 {
            x.or(y).unwrap_or_default()
        }

        async fn b(&self) -> i32 {
            0
        }

        async fn c(&self) -> Probe {
            Probe
        }
    }

    #[tokio::test]
    async fn conflicts_are_counted_as_async_graphql_reports_them() {
        let schema = Schema::new(Probe, async_graphql::EmptyMutation, EmptySubscription);
        for (query, conflicts) in [
            // The second `a`: its number of arguments, x and y. The third:
            // its number, and y. `b: c`: its name.
            ("{ a(x: 1, y: 2) a a(x: 1) b: a b: c { b } }", 6),
            ("{ c { a(x: 1) a(x: 2) } }", 1),
            (
                "{ ...F ...G } fragment F on Probe { a(x: 1) } fragment G on Probe { a(x: 2) }",
                1,
            ),
            ("{ ...F ...F } fragment F on Probe { a(x: 1) }", 0),
            // A field from a fragment is under its type condition.
            ("{ ...F a(x: 2) } fragment F on Probe { a(x: 1) }", 0),
            ("{ ... on Probe { a(x: 1) } ... on Probe { a(x: 2) } }", 1),
            ("{ ... { a(x: 1) } a(x: 2) }", 1),
            // Where it is defined, even when no operation spreads it.
            ("{ b } fragment U on Probe { a(x: 1) a(y: 1) }", 1),
        ] {
            let document = parse_query(query).expect("the query parses");
            let reported = schema
                .execute(query)
                .await
                .errors
                .iter()
                .filter(|error| error.message.contains(" conflict because "))
                .count();

            assert_eq!(
                count_conflicts(&document, u64::MAX),
                Some(conflicts),
                "{query}"
            );
            assert_eq!(u64::try_from(reported), Ok(conflicts), "{query}");
        }
    }

    #[test]
    fn counting_conflicts_stops_past_its_limit() {
        let document = parse_query("{ a(x: 1, y: 2) a a(x: 1) b: a b: c { b } }").unwrap();

        assert_eq!(count_conflicts(&document, 6), Some(6));
        assert_eq!(count_conflicts(&document, 5), None);
    }
}
