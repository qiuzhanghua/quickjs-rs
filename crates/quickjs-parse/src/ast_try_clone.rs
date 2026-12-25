//! Fallible deep-clone for the AST.
//!
//! The compiler clones AST subtrees, and the parser snapshots them on backtracking. The
//! derived `Clone` on the tree calls `handle_alloc_error` when the allocator refuses a
//! node, so every heap-owning AST type implements [`TryClone`] instead: the recursive
//! children go through `try_clone()`, strings through the fallible copy, and `Node<T>`
//! cells through [`Node::try_new`].

use crate::ast::*;
use crate::error::{PResult, TryClone, try_string};

macro_rules! try_clone_copy_enums {
    ($($ty:ty),* $(,)?) => {
        $(impl TryClone for $ty {
            fn try_clone(&self) -> PResult<$ty> {
                Ok(*self)
            }
        })*
    };
}

try_clone_copy_enums!(
    ProgramKind,
    PropertyKind,
    UnaryOp,
    UpdateOp,
    BinaryOp,
    LogicalOp,
    AssignOp,
);

impl<T: TryClone> TryClone for Node<T> {
    #[inline(never)]
    fn try_clone(&self) -> PResult<Node<T>> {
        Node::try_new((**self).try_clone()?)
    }
}

impl TryClone for Program {
    #[inline(never)]
    fn try_clone(&self) -> PResult<Program> {
        Ok(Program {
            kind: self.kind,
            body: self.body.try_clone()?,
            span: self.span,
            strict: self.strict,
        })
    }
}

impl TryClone for Ident {
    #[inline(never)]
    fn try_clone(&self) -> PResult<Ident> {
        Ok(Ident {
            name: try_string(&self.name)?,
            span: self.span,
        })
    }
}

impl TryClone for Stmt {
    #[inline(never)]
    fn try_clone(&self) -> PResult<Stmt> {
        Ok(Stmt {
            kind: self.kind.try_clone()?,
            span: self.span,
        })
    }
}

impl TryClone for StmtKind {
    #[inline(never)]
    fn try_clone(&self) -> PResult<StmtKind> {
        Ok(match self {
            StmtKind::Empty => StmtKind::Empty,
            StmtKind::Block(body) => StmtKind::Block(body.try_clone()?),
            StmtKind::Expr(expr) => StmtKind::Expr(expr.try_clone()?),
            StmtKind::If { test, cons, alt } => StmtKind::If {
                test: test.try_clone()?,
                cons: cons.try_clone()?,
                alt: alt.try_clone()?,
            },
            StmtKind::DoWhile { body, test } => StmtKind::DoWhile {
                body: body.try_clone()?,
                test: test.try_clone()?,
            },
            StmtKind::While { test, body } => StmtKind::While {
                test: test.try_clone()?,
                body: body.try_clone()?,
            },
            StmtKind::For {
                init,
                test,
                update,
                body,
            } => StmtKind::For {
                init: init.try_clone()?,
                test: test.try_clone()?,
                update: update.try_clone()?,
                body: body.try_clone()?,
            },
            StmtKind::ForIn { left, right, body } => StmtKind::ForIn {
                left: left.try_clone()?,
                right: right.try_clone()?,
                body: body.try_clone()?,
            },
            StmtKind::ForOf {
                is_await,
                left,
                right,
                body,
            } => StmtKind::ForOf {
                is_await: *is_await,
                left: left.try_clone()?,
                right: right.try_clone()?,
                body: body.try_clone()?,
            },
            StmtKind::Continue(label) => StmtKind::Continue(label.try_clone()?),
            StmtKind::Break(label) => StmtKind::Break(label.try_clone()?),
            StmtKind::Return(value) => StmtKind::Return(value.try_clone()?),
            StmtKind::With { object, body } => StmtKind::With {
                object: object.try_clone()?,
                body: body.try_clone()?,
            },
            StmtKind::Labeled { label, body } => StmtKind::Labeled {
                label: label.try_clone()?,
                body: body.try_clone()?,
            },
            StmtKind::Switch {
                discriminant,
                cases,
            } => StmtKind::Switch {
                discriminant: discriminant.try_clone()?,
                cases: cases.try_clone()?,
            },
            StmtKind::Throw(expr) => StmtKind::Throw(expr.try_clone()?),
            StmtKind::Try {
                block,
                handler,
                finalizer,
            } => StmtKind::Try {
                block: block.try_clone()?,
                handler: handler.try_clone()?,
                finalizer: finalizer.try_clone()?,
            },
            StmtKind::Debugger => StmtKind::Debugger,
            StmtKind::VarDecl(decl) => StmtKind::VarDecl(decl.try_clone()?),
            StmtKind::FuncDecl(func) => StmtKind::FuncDecl(func.try_clone()?),
            StmtKind::ClassDecl(class) => StmtKind::ClassDecl(class.try_clone()?),
            StmtKind::Import(import) => StmtKind::Import(import.try_clone()?),
            StmtKind::Export(export) => StmtKind::Export(export.try_clone()?),
        })
    }
}

impl TryClone for SwitchCase {
    #[inline(never)]
    fn try_clone(&self) -> PResult<SwitchCase> {
        Ok(SwitchCase {
            test: self.test.try_clone()?,
            body: self.body.try_clone()?,
            span: self.span,
        })
    }
}

impl TryClone for CatchClause {
    #[inline(never)]
    fn try_clone(&self) -> PResult<CatchClause> {
        Ok(CatchClause {
            param: self.param.try_clone()?,
            body: self.body.try_clone()?,
            span: self.span,
        })
    }
}

impl TryClone for ForInit {
    #[inline(never)]
    fn try_clone(&self) -> PResult<ForInit> {
        Ok(match self {
            ForInit::VarDecl(decl) => ForInit::VarDecl(decl.try_clone()?),
            ForInit::Expr(expr) => ForInit::Expr(expr.try_clone()?),
        })
    }
}

impl TryClone for ForHead {
    #[inline(never)]
    fn try_clone(&self) -> PResult<ForHead> {
        Ok(match self {
            ForHead::VarDecl(decl) => ForHead::VarDecl(decl.try_clone()?),
            ForHead::Assign(pattern) => ForHead::Assign(pattern.try_clone()?),
        })
    }
}

impl TryClone for VarDecl {
    #[inline(never)]
    fn try_clone(&self) -> PResult<VarDecl> {
        Ok(VarDecl {
            kind: self.kind,
            declarators: self.declarators.try_clone()?,
            span: self.span,
        })
    }
}

impl TryClone for Declarator {
    #[inline(never)]
    fn try_clone(&self) -> PResult<Declarator> {
        Ok(Declarator {
            target: self.target.try_clone()?,
            init: self.init.try_clone()?,
            span: self.span,
        })
    }
}

impl TryClone for Function {
    #[inline(never)]
    fn try_clone(&self) -> PResult<Function> {
        Ok(Function {
            name: self.name.try_clone()?,
            params: self.params.try_clone()?,
            body: self.body.try_clone()?,
            is_async: self.is_async,
            is_generator: self.is_generator,
            strict: self.strict,
            is_arrow: self.is_arrow,
            has_direct_eval: self.has_direct_eval,
            span: self.span,
            params_span: self.params_span,
            source_span: self.source_span,
        })
    }
}

impl TryClone for FunctionBody {
    #[inline(never)]
    fn try_clone(&self) -> PResult<FunctionBody> {
        Ok(match self {
            FunctionBody::Block(body) => FunctionBody::Block(body.try_clone()?),
            FunctionBody::Expr(expr) => FunctionBody::Expr(expr.try_clone()?),
        })
    }
}

impl TryClone for Class {
    #[inline(never)]
    fn try_clone(&self) -> PResult<Class> {
        Ok(Class {
            name: self.name.try_clone()?,
            super_class: self.super_class.try_clone()?,
            elements: self.elements.try_clone()?,
            span: self.span,
            body_end: self.body_end,
        })
    }
}

impl TryClone for ClassElement {
    #[inline(never)]
    fn try_clone(&self) -> PResult<ClassElement> {
        Ok(match self {
            ClassElement::Method {
                key,
                is_static,
                kind,
                func,
                span,
            } => ClassElement::Method {
                key: key.try_clone()?,
                is_static: *is_static,
                kind: *kind,
                func: func.try_clone()?,
                span: *span,
            },
            ClassElement::Field {
                key,
                is_static,
                value,
                span,
            } => ClassElement::Field {
                key: key.try_clone()?,
                is_static: *is_static,
                value: value.try_clone()?,
                span: *span,
            },
            ClassElement::StaticBlock {
                body,
                body_start,
                span,
            } => ClassElement::StaticBlock {
                body: body.try_clone()?,
                body_start: *body_start,
                span: *span,
            },
        })
    }
}

impl TryClone for PropName {
    #[inline(never)]
    fn try_clone(&self) -> PResult<PropName> {
        Ok(match self {
            PropName::Literal(key) => PropName::Literal(key.try_clone()?),
            PropName::Computed(expr) => PropName::Computed(expr.try_clone()?),
            PropName::Private(ident) => PropName::Private(ident.try_clone()?),
        })
    }
}

impl TryClone for Pattern {
    #[inline(never)]
    fn try_clone(&self) -> PResult<Pattern> {
        Ok(Pattern {
            kind: self.kind.try_clone()?,
            span: self.span,
        })
    }
}

impl TryClone for PatternKind {
    #[inline(never)]
    fn try_clone(&self) -> PResult<PatternKind> {
        Ok(match self {
            PatternKind::Ident(ident) => PatternKind::Ident(ident.try_clone()?),
            PatternKind::Array { elements, rest } => PatternKind::Array {
                elements: elements.try_clone()?,
                rest: rest.try_clone()?,
            },
            PatternKind::Object { properties, rest } => PatternKind::Object {
                properties: properties.try_clone()?,
                rest: rest.try_clone()?,
            },
            PatternKind::Assign { target, default } => PatternKind::Assign {
                target: target.try_clone()?,
                default: default.try_clone()?,
            },
            PatternKind::Member(member) => PatternKind::Member(member.try_clone()?),
            PatternKind::Rest(target) => PatternKind::Rest(target.try_clone()?),
            PatternKind::Invalid(expr) => PatternKind::Invalid(expr.try_clone()?),
        })
    }
}

impl TryClone for PatternElement {
    #[inline(never)]
    fn try_clone(&self) -> PResult<PatternElement> {
        Ok(match self {
            PatternElement::Pattern(pattern) => PatternElement::Pattern(pattern.try_clone()?),
            PatternElement::Property {
                key,
                value,
                shorthand,
                span,
            } => PatternElement::Property {
                key: key.try_clone()?,
                value: value.try_clone()?,
                shorthand: *shorthand,
                span: *span,
            },
        })
    }
}

impl TryClone for RestElement {
    #[inline(never)]
    fn try_clone(&self) -> PResult<RestElement> {
        Ok(match self {
            RestElement::Pattern(pattern) => RestElement::Pattern(pattern.try_clone()?),
            RestElement::Member(member) => RestElement::Member(member.try_clone()?),
        })
    }
}

impl TryClone for MemberPattern {
    #[inline(never)]
    fn try_clone(&self) -> PResult<MemberPattern> {
        Ok(MemberPattern {
            object: self.object.try_clone()?,
            property: self.property.try_clone()?,
            span: self.span,
            op_pos: self.op_pos,
        })
    }
}

impl TryClone for Expr {
    #[inline(never)]
    fn try_clone(&self) -> PResult<Expr> {
        Ok(Expr {
            kind: self.kind.try_clone()?,
            span: self.span,
            op_pos: self.op_pos,
        })
    }
}

impl TryClone for ExprKind {
    #[inline(never)]
    fn try_clone(&self) -> PResult<ExprKind> {
        Ok(match self {
            ExprKind::Ident(ident) => ExprKind::Ident(ident.try_clone()?),
            ExprKind::Null => ExprKind::Null,
            ExprKind::Bool(value) => ExprKind::Bool(*value),
            ExprKind::Number(value) => ExprKind::Number(*value),
            ExprKind::BigInt { digits, radix } => ExprKind::BigInt {
                digits: try_string(digits)?,
                radix: *radix,
            },
            ExprKind::String(text) => ExprKind::String(text.try_clone()?),
            ExprKind::RegExp { pattern, flags } => ExprKind::RegExp {
                pattern: try_string(pattern)?,
                flags: try_string(flags)?,
            },
            ExprKind::This => ExprKind::This,
            ExprKind::Array { elements } => ExprKind::Array {
                elements: elements.try_clone()?,
            },
            ExprKind::Object(properties) => ExprKind::Object(properties.try_clone()?),
            ExprKind::Function(func) => ExprKind::Function(func.try_clone()?),
            ExprKind::Arrow(func) => ExprKind::Arrow(func.try_clone()?),
            ExprKind::Class(class) => ExprKind::Class(class.try_clone()?),
            ExprKind::Template(template) => ExprKind::Template(template.try_clone()?),
            ExprKind::TaggedTemplate { tag, quasi } => ExprKind::TaggedTemplate {
                tag: tag.try_clone()?,
                quasi: quasi.try_clone()?,
            },
            ExprKind::Member {
                object,
                property,
                optional,
            } => ExprKind::Member {
                object: object.try_clone()?,
                property: property.try_clone()?,
                optional: *optional,
            },
            ExprKind::Call {
                callee,
                arguments,
                optional,
            } => ExprKind::Call {
                callee: callee.try_clone()?,
                arguments: arguments.try_clone()?,
                optional: *optional,
            },
            ExprKind::New { callee, arguments } => ExprKind::New {
                callee: callee.try_clone()?,
                arguments: arguments.try_clone()?,
            },
            ExprKind::NewTarget => ExprKind::NewTarget,
            ExprKind::ImportMeta => ExprKind::ImportMeta,
            ExprKind::ImportCall(specifier, options, phase) => {
                ExprKind::ImportCall(specifier.try_clone()?, options.try_clone()?, *phase)
            }
            ExprKind::SuperCall(arguments) => ExprKind::SuperCall(arguments.try_clone()?),
            ExprKind::SuperProp => ExprKind::SuperProp,
            ExprKind::Unary { op, argument } => ExprKind::Unary {
                op: *op,
                argument: argument.try_clone()?,
            },
            ExprKind::Update {
                op,
                argument,
                prefix,
            } => ExprKind::Update {
                op: *op,
                argument: argument.try_clone()?,
                prefix: *prefix,
            },
            ExprKind::Binary { op, left, right } => ExprKind::Binary {
                op: *op,
                left: left.try_clone()?,
                right: right.try_clone()?,
            },
            ExprKind::Logical { op, left, right } => ExprKind::Logical {
                op: *op,
                left: left.try_clone()?,
                right: right.try_clone()?,
            },
            ExprKind::Conditional { test, cons, alt } => ExprKind::Conditional {
                test: test.try_clone()?,
                cons: cons.try_clone()?,
                alt: alt.try_clone()?,
            },
            ExprKind::Assign { op, target, value } => ExprKind::Assign {
                op: *op,
                target: target.try_clone()?,
                value: value.try_clone()?,
            },
            ExprKind::Paren(expr) => ExprKind::Paren(expr.try_clone()?),
            ExprKind::Sequence(exprs) => ExprKind::Sequence(exprs.try_clone()?),
            ExprKind::Yield { argument, delegate } => ExprKind::Yield {
                argument: argument.try_clone()?,
                delegate: *delegate,
            },
            ExprKind::Await(expr) => ExprKind::Await(expr.try_clone()?),
            ExprKind::Spread(expr) => ExprKind::Spread(expr.try_clone()?),
            ExprKind::OptionalChain(expr) => ExprKind::OptionalChain(expr.try_clone()?),
            ExprKind::PrivateIn { name, object } => ExprKind::PrivateIn {
                name: name.try_clone()?,
                object: object.try_clone()?,
            },
        })
    }
}

impl TryClone for ArrayElement {
    #[inline(never)]
    fn try_clone(&self) -> PResult<ArrayElement> {
        Ok(match self {
            ArrayElement::Expr(expr) => ArrayElement::Expr(expr.try_clone()?),
            ArrayElement::Spread(expr) => ArrayElement::Spread(expr.try_clone()?),
        })
    }
}

impl TryClone for ObjectProperty {
    #[inline(never)]
    fn try_clone(&self) -> PResult<ObjectProperty> {
        Ok(match self {
            ObjectProperty::Property {
                key,
                value,
                kind,
                shorthand,
                span,
            } => ObjectProperty::Property {
                key: key.try_clone()?,
                value: value.try_clone()?,
                kind: *kind,
                shorthand: *shorthand,
                span: *span,
            },
            ObjectProperty::Spread(expr) => ObjectProperty::Spread(expr.try_clone()?),
        })
    }
}

impl TryClone for TemplateLiteral {
    #[inline(never)]
    fn try_clone(&self) -> PResult<TemplateLiteral> {
        Ok(TemplateLiteral {
            quasis: self.quasis.try_clone()?,
            expressions: self.expressions.try_clone()?,
        })
    }
}

impl TryClone for TemplateChunk {
    #[inline(never)]
    fn try_clone(&self) -> PResult<TemplateChunk> {
        Ok(TemplateChunk {
            cooked: self.cooked.try_clone()?,
            raw: try_string(&self.raw)?,
            tail: self.tail,
        })
    }
}

impl TryClone for MemberProp {
    #[inline(never)]
    fn try_clone(&self) -> PResult<MemberProp> {
        Ok(match self {
            MemberProp::Ident(ident) => MemberProp::Ident(ident.try_clone()?),
            MemberProp::Computed(expr) => MemberProp::Computed(expr.try_clone()?),
            MemberProp::Private(ident) => MemberProp::Private(ident.try_clone()?),
        })
    }
}

impl TryClone for ImportDecl {
    #[inline(never)]
    fn try_clone(&self) -> PResult<ImportDecl> {
        Ok(ImportDecl {
            phase: self.phase,
            specifiers: self.specifiers.try_clone()?,
            source: try_string(&self.source)?,
            attributes: self.attributes.try_clone()?,
            span: self.span,
        })
    }
}

impl TryClone for ImportSpecifier {
    #[inline(never)]
    fn try_clone(&self) -> PResult<ImportSpecifier> {
        Ok(match self {
            ImportSpecifier::Default(ident) => ImportSpecifier::Default(ident.try_clone()?),
            ImportSpecifier::Namespace(ident) => ImportSpecifier::Namespace(ident.try_clone()?),
            ImportSpecifier::Named { imported, local } => ImportSpecifier::Named {
                imported: imported.try_clone()?,
                local: local.try_clone()?,
            },
        })
    }
}

impl TryClone for ImportAttribute {
    #[inline(never)]
    fn try_clone(&self) -> PResult<ImportAttribute> {
        Ok(ImportAttribute {
            key: try_string(&self.key)?,
            value: try_string(&self.value)?,
            span: self.span,
        })
    }
}

impl TryClone for ExportDecl {
    #[inline(never)]
    fn try_clone(&self) -> PResult<ExportDecl> {
        Ok(ExportDecl {
            kind: self.kind.try_clone()?,
            span: self.span,
        })
    }
}

impl TryClone for ExportKind {
    #[inline(never)]
    fn try_clone(&self) -> PResult<ExportKind> {
        Ok(match self {
            ExportKind::Declaration(stmt) => ExportKind::Declaration(stmt.try_clone()?),
            ExportKind::Default(expr) => ExportKind::Default(expr.try_clone()?),
            ExportKind::Named {
                specifiers,
                source,
                attributes,
            } => ExportKind::Named {
                specifiers: specifiers.try_clone()?,
                source: source.try_clone()?,
                attributes: attributes.try_clone()?,
            },
            ExportKind::All {
                source,
                exported,
                attributes,
            } => ExportKind::All {
                source: try_string(source)?,
                exported: exported.try_clone()?,
                attributes: attributes.try_clone()?,
            },
        })
    }
}

impl TryClone for ExportSpecifier {
    #[inline(never)]
    fn try_clone(&self) -> PResult<ExportSpecifier> {
        Ok(ExportSpecifier {
            local: self.local.try_clone()?,
            exported: self.exported.try_clone()?,
            span: self.span,
        })
    }
}
