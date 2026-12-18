use std::collections::HashMap;

use crate::parser::{IncludeContent, IncludeContext, IncludeFileHandler, IncludeResolution};

#[derive(Debug)]
pub(crate) struct InlineFileHandler(HashMap<&'static str, &'static str>);

impl InlineFileHandler {
    pub(crate) fn from_pairs<const N: usize>(pairs: [(&'static str, &'static str); N]) -> Self {
        Self(pairs.into_iter().collect())
    }
}

impl IncludeFileHandler for InlineFileHandler {
    fn resolve_target(&self, context: &IncludeContext<'_>) -> IncludeResolution {
        let target = context.target();
        self.0.get(target).map_or(IncludeResolution::NotFound, |v| {
            IncludeResolution::Found(IncludeContent::new(*v))
        })
    }
}
