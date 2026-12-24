/// A macro of async-graphql.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MacroKind {
    ComplexObject,
    Description,
    Directive,
    Enum,
    InputObject,
    Interface,
    MergedObject,
    MergedSubscription,
    NewType,
    Object,
    OneofObject,
    Scalar,
    SimpleObject,
    Subscription,
    TypeDirective,
    Union,
}

impl MacroKind {
    pub const ALL: [MacroKind; 16] = [
        MacroKind::ComplexObject,
        MacroKind::Description,
        MacroKind::Directive,
        MacroKind::Enum,
        MacroKind::InputObject,
        MacroKind::Interface,
        MacroKind::MergedObject,
        MacroKind::MergedSubscription,
        MacroKind::NewType,
        MacroKind::Object,
        MacroKind::OneofObject,
        MacroKind::Scalar,
        MacroKind::SimpleObject,
        MacroKind::Subscription,
        MacroKind::TypeDirective,
        MacroKind::Union,
    ];

    /// The name the macro is exported under.
    pub const fn name(self) -> &'static str {
        match self {
            MacroKind::ComplexObject => "ComplexObject",
            MacroKind::Description => "Description",
            MacroKind::Directive => "Directive",
            MacroKind::Enum => "Enum",
            MacroKind::InputObject => "InputObject",
            MacroKind::Interface => "Interface",
            MacroKind::MergedObject => "MergedObject",
            MacroKind::MergedSubscription => "MergedSubscription",
            MacroKind::NewType => "NewType",
            MacroKind::Object => "Object",
            MacroKind::OneofObject => "OneofObject",
            MacroKind::Scalar => "Scalar",
            MacroKind::SimpleObject => "SimpleObject",
            MacroKind::Subscription => "Subscription",
            MacroKind::TypeDirective => "TypeDirective",
            MacroKind::Union => "Union",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// How the macro is applied and what it does to the item.
    pub const fn style(self) -> MacroStyle {
        match self {
            MacroKind::Object
            | MacroKind::ComplexObject
            | MacroKind::Subscription
            | MacroKind::Scalar => MacroStyle::Impl,
            MacroKind::Directive | MacroKind::TypeDirective => MacroStyle::Function,
            MacroKind::Description
            | MacroKind::Enum
            | MacroKind::InputObject
            | MacroKind::Interface
            | MacroKind::MergedObject
            | MacroKind::MergedSubscription
            | MacroKind::NewType
            | MacroKind::OneofObject
            | MacroKind::SimpleObject
            | MacroKind::Union => MacroStyle::Derive,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroStyle {
    /// A derive. The compiler keeps the item; the output is added to it.
    Derive,
    /// An attribute on an `impl` block, which is kept with small changes to its
    /// signatures. The output is added to it.
    Impl,
    /// An attribute on a function, which the output replaces.
    Function,
}
