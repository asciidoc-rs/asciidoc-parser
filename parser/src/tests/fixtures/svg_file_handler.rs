use std::collections::HashMap;

use crate::parser::{SvgContext, SvgFileHandler};

/// A test [`SvgFileHandler`] that resolves a fixed set of resolved image paths
/// to SVG file contents.
#[derive(Debug)]
pub(crate) struct SvgFileHandlerFixture(HashMap<&'static str, &'static str>);

impl SvgFileHandlerFixture {
    pub(crate) fn from_pairs<const N: usize>(pairs: [(&'static str, &'static str); N]) -> Self {
        Self(pairs.into_iter().collect())
    }
}

impl SvgFileHandler for SvgFileHandlerFixture {
    fn resolve_svg(&self, context: &SvgContext<'_>) -> Option<String> {
        self.0.get(context.target()).map(|v| v.to_string())
    }
}
