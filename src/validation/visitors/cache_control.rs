use crate::{
    CacheControl, Positioned,
    parser::types::{ExecutableDocument, Field, SelectionSet},
    registry::{MetaType, Registry},
    validation::visitor::{VisitMode, Visitor, VisitorContext},
};

/// Finds how long a response may be cached, see [`CacheControl`].
pub struct CacheControlCalculate<'a> {
    /// Unset until the visit of the document ends.
    pub cache_control: &'a mut CacheControl,
    /// The lowest max age, and the scope, that were met.
    met: CacheControl,
}

impl<'a> CacheControlCalculate<'a> {
    pub fn new(cache_control: &'a mut CacheControl) -> Self {
        Self {
            cache_control,
            met: CacheControl::default(),
        }
    }

    /// Meets something that has to have a max age, and has none.
    fn lacks_max_age(&mut self, registry: &Registry) {
        self.met = self.met.merge(&registry.max_age_if_unset());
    }
}

// A fragment that is spread again adds nothing: what it has is merged already.
impl<'a> Visitor<'a> for CacheControlCalculate<'_> {
    fn mode(&self) -> VisitMode {
        VisitMode::Inline
    }

    fn exit_document(&mut self, ctx: &mut VisitorContext<'a>, _doc: &'a ExecutableDocument) {
        if ctx.registry.uses_cache_control {
            if !self.met.has_max_age() {
                self.met.max_age = CacheControl::NO_STORE;
            }
            *self.cache_control = self.met;
        }
    }

    fn enter_selection_set(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        _selection_set: &'a Positioned<SelectionSet>,
    ) {
        let ty = ctx.current_type();
        if let Some(MetaType::Object { cache_control, .. }) = ty {
            self.met = self.met.merge(cache_control);
        }
        // The objects of `_entities` answer for the field.
        if ctx.parent_type().is_some_and(is_entity_union) && ty.is_some_and(lacks_max_age) {
            self.lacks_max_age(ctx.registry);
        }
    }

    fn enter_field(&mut self, ctx: &mut VisitorContext<'a>, field: &'a Positioned<Field>) {
        let Some(parent) = ctx.parent_type() else {
            return;
        };
        let Some(field) = parent.field_by_name(&field.node.name.node) else {
            return;
        };
        self.met = self.met.merge(&field.cache_control);
        if field.cache_control.has_max_age() {
            return;
        }
        let answered = match ctx.current_type() {
            Some(ty) if ty.is_composite() => is_entity_union(ty) || !lacks_max_age(ty),
            _ => !ctx.registry.is_root(parent.name()) || !lacks_max_age(parent),
        };
        if !answered {
            self.lacks_max_age(ctx.registry);
        }
    }
}

/// Whether this type leaves it to its fields to have a max age.
fn lacks_max_age(ty: &MetaType) -> bool {
    match ty {
        MetaType::Object { cache_control, .. } => !cache_control.has_max_age(),
        _ => true,
    }
}

fn is_entity_union(ty: &MetaType) -> bool {
    ty.name() == "_Entity"
}
