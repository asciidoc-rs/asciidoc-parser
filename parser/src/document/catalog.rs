use std::collections::{BTreeMap, HashMap};

use crate::{
    Span,
    content::FootnoteDeferred,
    internal::debug::DebugHashMapFrom,
    parser::{InlineRenderer, XrefSignifier},
};

/// Document catalog for tracking referenceable elements.
///
/// The catalog maintains a registry of all elements that can be referenced
/// via cross-references, including anchors, sections, and bibliography entries.
/// It provides functionality for registering new references, resolving
/// reference text to IDs, and detecting duplicate IDs.
#[derive(Clone)]
pub struct Catalog {
    /// Primary registry mapping IDs to reference entries.
    ///
    /// A [`BTreeMap`] (rather than a `HashMap`) so that iteration — and thus
    /// the public [`ids`](Self::ids)/[`entries`](Self::entries) accessors — is
    /// deterministic (sorted by ID) across process runs, which a
    /// multi-document pipeline relies on for reproducible output.
    pub(crate) refs: BTreeMap<String, RefEntry>,

    /// Reverse lookup cache: reftext -> ID. A [`BTreeMap`] for the same
    /// determinism reason as [`refs`](Self::refs).
    pub(crate) reftext_to_id: BTreeMap<String, String>,

    /// Footnotes registered (in document order) while substituting inline
    /// macros. Each entry corresponds to a `footnote:[…]` macro that *defined*
    /// a footnote; subsequent references to an existing footnote (via a
    /// repeated ID) reuse an entry rather than adding a new one.
    ///
    /// A nested document (an AsciiDoc table cell) keeps its own footnote list:
    /// footnotes defined inside a cell are *not* shared with the main document.
    pub(crate) footnotes: Vec<FootnoteEntry>,

    /// For each footnote ID, the position in [`footnotes`](Self::footnotes) of
    /// the *first* footnote registered with it, so that
    /// [`footnote_with_id`](Self::footnote_with_id) need not scan the whole
    /// list (which made a document of many named footnotes quadratic to
    /// parse). This is bookkeeping derived from `footnotes`, so it takes no
    /// part in equality.
    footnote_ids: HashMap<String, usize>,

    /// Images referenced by `image:`/`image::` macros, recorded in document
    /// order while substituting inline macros — but only when the parser was
    /// configured with
    /// [`with_catalog_assets(true)`](crate::Parser::with_catalog_assets)
    /// (Asciidoctor's `catalog_assets` API option). Empty otherwise.
    pub(crate) images: Vec<ImageReference>,

    /// Link targets referenced by `link:`/`mailto:` macros and by bare URL and
    /// email autolinks, recorded in document order while substituting inline
    /// macros — but only when the parser was configured with
    /// [`with_catalog_assets(true)`](crate::Parser::with_catalog_assets)
    /// (Asciidoctor's `catalog_assets` API option). Empty otherwise.
    ///
    /// Each entry is the final link target as it appears in the rendered `href`
    /// (e.g. `https://example.org`, `mailto:fred@example.com`), matching
    /// Asciidoctor's `catalog[:links]`.
    pub(crate) links: Vec<String>,

    /// AsciiDoc files that were included into this document, keyed by the
    /// include target relative to the outermost document with its AsciiDoc
    /// extension removed (e.g. `other-chapters` for
    /// `include::other-chapters.adoc[]`). The value records whether the file
    /// was ever included *in full*: `true` when at least one include merged the
    /// whole file, `false` when every include of it selected only a
    /// `lines`/`tag(s)` portion.
    ///
    /// The preprocessor records each include while it expands `include::`
    /// directives (before parsing); `Parser::parse_deferred` folds those into
    /// this map via [`register_include`](Self::register_include), and it
    /// survives into the document's catalog. It lets an
    /// inter-document cross reference whose target names an included file
    /// collapse to a same-document reference — the target's anchors are now
    /// part of *this* document — but only when the file was included in
    /// full, since a partial include may not have carried the referenced
    /// anchor across. See [`interpret_xref_target`](crate::content).
    pub(crate) includes: HashMap<String, bool>,

    /// For each `{base_id}{separator}` prefix that
    /// [`generate_and_register_unique_id`](Self::generate_and_register_unique_id)
    /// has had to disambiguate, the lowest numeric suffix not yet known to be
    /// taken.
    ///
    /// Without it, the n-th block to share a base ID re-probes every suffix
    /// from `2` up, which makes a document of many identically-titled
    /// sections quadratic to parse. Because [`refs`](Self::refs) only ever
    /// grows, every suffix below the recorded value stays taken, so resuming
    /// the search there finds the same ID a search from `2` would. This is
    /// bookkeeping derived from `refs`, so it takes no part in equality.
    unique_id_next_suffix: HashMap<String, usize>,

    /// Every ID added to [`refs`](Self::refs), in the order it was added, so
    /// that [`roll_back`](Self::roll_back) can remove the ones a speculative
    /// parse added. This is bookkeeping, so it takes no part in equality.
    registered_ids: Vec<String>,

    /// For each ID whose reference text is the title of the element that
    /// registered it, the byte offset of that title's source. Only a title that
    /// defers a cross-reference is recorded: those are the titles the
    /// document-order title pass (`document::title_refs`) resolves.
    ///
    /// The pass reads this to decide whether a reference to an ID should show
    /// a title it resolved. Two conditions are known only when the ID is
    /// registered: the element *won* the ID (a rejected duplicate did not),
    /// and no explicit reftext shadows its title. This is bookkeeping, so it
    /// takes no part in equality.
    title_reftexts: HashMap<String, usize>,

    /// For each ID that was generated from its element's title, which
    /// Asciidoctor converts then and there, the byte offset of that title's
    /// source. Only a title that defers a cross-reference is recorded, but it
    /// is whether or not an explicit reftext shadows it. Bookkeeping for the
    /// same pass.
    converted_titles: HashMap<String, usize>,
}

impl PartialEq for Catalog {
    fn eq(&self, other: &Self) -> bool {
        self.refs == other.refs
            && self.reftext_to_id == other.reftext_to_id
            && self.footnotes == other.footnotes
            && self.images == other.images
            && self.links == other.links
            && self.includes == other.includes
    }
}

impl Eq for Catalog {}

impl Default for Catalog {
    fn default() -> Self {
        Self::new()
    }
}

impl Catalog {
    pub(crate) fn new() -> Self {
        Self {
            refs: BTreeMap::new(),
            reftext_to_id: BTreeMap::new(),
            footnotes: Vec::new(),
            footnote_ids: HashMap::new(),
            images: Vec::new(),
            links: Vec::new(),
            includes: HashMap::new(),
            unique_id_next_suffix: HashMap::new(),
            registered_ids: Vec::new(),
            title_reftexts: HashMap::new(),
            converted_titles: HashMap::new(),
        }
    }

    /// Register a new referenceable element in the catalog.
    ///
    /// # Arguments
    /// * `id` - The unique identifier for the element
    /// * `reftext` - Optional reference text for the element
    /// * `ref_type` - Type of referenceable element
    ///
    /// # Returns
    /// * `Ok(())` if the element was successfully registered
    /// * `Err(DuplicateIdError)` if the ID is already in use
    pub(crate) fn register_ref(
        &mut self,
        id: &str,
        reftext: Option<&str>,
        ref_type: RefType,
    ) -> Result<(), DuplicateIdError> {
        if self.refs.contains_key(id) {
            return Err(DuplicateIdError(id.to_string()));
        }

        let entry = RefEntry {
            id: id.to_string(),
            reftext: reftext.map(|s| s.to_owned()),
            ref_type,
            signifier: None,
        };

        self.refs.insert(id.to_string(), entry);
        self.registered_ids.push(id.to_string());

        if let Some(reftext) = reftext {
            self.reftext_to_id
                .entry(reftext.to_string())
                .or_insert_with(|| id.to_string());
        }

        Ok(())
    }

    /// Generate a unique ID based on a base ID and register it in the catalog.
    ///
    /// If the base ID is not in use, it is returned as-is. Otherwise, numeric
    /// suffixes are appended until a unique ID is found. The generated ID is
    /// then registered in the catalog with the provided parameters.
    ///
    /// # Arguments
    /// * `base_id` - The base identifier to use
    /// * `reftext` - Optional reference text for the element
    /// * `ref_type` - Type of referenceable element
    ///
    /// # Returns
    /// The unique ID that was generated and registered.
    pub(crate) fn generate_and_register_unique_id(
        &mut self,
        base_id: &str,
        reftext: Option<&str>,
        ref_type: RefType,
        separator: &str,
    ) -> String {
        let unique_id = if !self.contains_id(base_id) {
            base_id.to_string()
        } else {
            let prefix = format!("{base_id}{separator}");
            let next_suffix = self.unique_id_next_suffix.entry(prefix).or_insert(2);

            loop {
                let candidate = format!("{base_id}{separator}{next_suffix}");
                *next_suffix += 1;
                if !self.refs.contains_key(&candidate) {
                    break candidate;
                }
            }
        };

        // Register the generated unique ID.
        let entry = RefEntry {
            id: unique_id.clone(),
            reftext: reftext.map(|s| s.to_owned()),
            ref_type,
            signifier: None,
        };

        self.refs.insert(unique_id.clone(), entry);
        self.registered_ids.push(unique_id.clone());

        if let Some(reftext) = reftext {
            self.reftext_to_id
                .entry(reftext.to_string())
                .or_insert_with(|| unique_id.clone());
        }

        unique_id
    }

    /// Returns the reference entry registered under `id`, if any.
    pub fn entry(&self, id: &str) -> Option<&RefEntry> {
        self.refs.get(id)
    }

    /// Returns `true` if an ID is already registered in the catalog.
    pub fn contains_id(&self, id: &str) -> bool {
        self.refs.contains_key(id)
    }

    /// Resolve reference text to an ID, if possible.
    pub fn resolve_id(&self, reftext: &str) -> Option<&str> {
        self.reftext_to_id.get(reftext).map(String::as_str)
    }

    /// Resolves `target` to a registered same-document ID: a direct ID match
    /// first, then a natural (reference-text) match — the two-step lookup
    /// [`CatalogResolver`](crate::parser::CatalogResolver) performs inline,
    /// and that the document-order title resolution passes
    /// (`document::title_refs`, and its parse-time counterpart
    /// `document::title_freeze`) also need, to tell whether a cross-reference
    /// target names a *recomputable* title rather than an ordinary anchor or
    /// an unresolved/cross-document target.
    pub(crate) fn same_document_id(&self, target: &str) -> Option<String> {
        if self.contains_id(target) {
            Some(target.to_string())
        } else {
            self.resolve_id(target).map(str::to_owned)
        }
    }

    /// Overwrites an already-registered element's reference text.
    ///
    /// Used only to install a title's *frozen* reference text once computed
    /// (`document::title_freeze`, issue #1110's parse-time demand-driven
    /// freeze), so a plain (non-title) cross-reference to it — which, unlike
    /// a title-to-title one, is never re-resolved against the tree — still
    /// sees the same frozen text. A no-op if `id` is not registered.
    ///
    /// The reverse (reftext -> id) lookup is updated to match: when the old
    /// reftext still points at `id` there, it is handed over to another
    /// entry that also carries that same (duplicate) reftext, if one exists,
    /// or removed otherwise — a natural cross-reference to the vacated text
    /// should still resolve to whichever entry legitimately keeps it, the
    /// same as if `id` had never claimed it first.
    pub(crate) fn set_reftext(&mut self, id: &str, reftext: String) {
        let Some(entry) = self.refs.get_mut(id) else {
            return;
        };
        let previous = entry.reftext.replace(reftext.clone());

        if let Some(previous) = previous
            && self.reftext_to_id.get(&previous).map(String::as_str) == Some(id)
        {
            let other_owner = self
                .refs
                .iter()
                .find(|(other_id, entry)| {
                    other_id.as_str() != id && entry.reftext.as_deref() == Some(previous.as_str())
                })
                .map(|(other_id, _)| other_id.clone());

            match other_owner {
                Some(other_id) => {
                    self.reftext_to_id.insert(previous, other_id);
                }
                None => {
                    self.reftext_to_id.remove(&previous);
                }
            }
        }

        self.reftext_to_id
            .entry(reftext)
            .or_insert_with(|| id.to_string());
    }

    /// Attaches an [`XrefSignifier`] to an already-registered element, so a
    /// cross-reference to it can build `full`/`short`
    /// [`xrefstyle`](crate::parser::XrefStyle) text. A no-op if `id` is not
    /// registered.
    pub(crate) fn set_signifier(&mut self, id: &str, signifier: XrefSignifier) {
        if let Some(entry) = self.refs.get_mut(id) {
            entry.signifier = Some(signifier);
        }
    }

    /// Records that `id`'s reference text is the title whose source is
    /// `title`. Called only just after `id` was registered to the element that
    /// title belongs to, so it never names an ID another element owns.
    pub(crate) fn set_title_reftext(&mut self, id: &str, title: Span<'_>) {
        self.title_reftexts
            .insert(id.to_string(), title.byte_offset());
    }

    /// Whether `id`'s reference text is the title whose source is `title`: the
    /// element that owns `id` registered it with that title as its reftext.
    pub(crate) fn is_title_reftext(&self, id: &str, title: Span<'_>) -> bool {
        self.title_reftexts.get(id) == Some(&title.byte_offset())
    }

    /// Records that the title whose source is `title` was converted while the
    /// document was parsed, to generate `id` from it.
    pub(crate) fn set_title_converted(&mut self, id: &str, title: Span<'_>) {
        self.converted_titles
            .insert(id.to_string(), title.byte_offset());
    }

    /// Whether the title whose source is `title` was converted while the
    /// document was parsed, to generate `id` from it.
    pub(crate) fn is_title_converted(&self, id: &str, title: Span<'_>) -> bool {
        self.converted_titles.get(id) == Some(&title.byte_offset())
    }

    /// Returns an iterator over all registered reference IDs, sorted by ID.
    ///
    /// This lets a multi-document pipeline enumerate a document's anchors and
    /// section IDs (for example, to build a global cross-reference index)
    /// without re-walking the block tree. The order is deterministic across
    /// process runs, so any output derived from it is reproducible.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.refs.keys().map(String::as_str)
    }

    /// Returns an iterator over all registered reference entries, sorted by ID.
    ///
    /// Each item pairs an ID with its [`RefEntry`] (which also carries the
    /// entry's reftext and [`RefType`]). The order is deterministic across
    /// process runs, so any output derived from it is reproducible.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &RefEntry)> {
        self.refs.iter().map(|(id, entry)| (id.as_str(), entry))
    }

    /// Returns the number of registered references.
    pub fn len(&self) -> usize {
        self.refs.len()
    }

    /// Returns `true` if the catalog contains no registered references.
    pub fn is_empty(&self) -> bool {
        self.refs.is_empty()
    }

    /// Returns the footnotes registered in this document, in document order.
    pub fn footnotes(&self) -> &[FootnoteEntry] {
        &self.footnotes
    }

    /// Registers a newly-defined [`FootnoteEntry`].
    pub(crate) fn register_footnote(&mut self, footnote: FootnoteEntry) {
        if let Some(id) = footnote.id.as_ref() {
            // The first footnote registered with an ID keeps it, as a scan of
            // the list in document order would find.
            self.footnote_ids
                .entry(id.clone())
                .or_insert(self.footnotes.len());
        }

        self.footnotes.push(footnote);
    }

    /// Returns the registered footnote with the given ID, if one exists. When
    /// more than one footnote was registered with the ID, returns the first.
    pub(crate) fn footnote_with_id(&self, id: &str) -> Option<&FootnoteEntry> {
        self.footnote_ids
            .get(id)
            .and_then(|&position| self.footnotes.get(position))
    }

    /// Returns the images referenced in this document, in document order.
    ///
    /// This list is populated only when the parser was configured with
    /// [`with_catalog_assets(true)`](crate::Parser::with_catalog_assets); it is
    /// empty otherwise.
    pub fn images(&self) -> &[ImageReference] {
        &self.images
    }

    /// Records a referenced image (an `image:`/`image::` macro target) in
    /// document order.
    pub(crate) fn register_image(&mut self, target: String, imagesdir: Option<String>) {
        self.images.push(ImageReference { target, imagesdir });
    }

    /// Returns the link targets referenced in this document, in document order.
    ///
    /// This list is populated only when the parser was configured with
    /// [`with_catalog_assets(true)`](crate::Parser::with_catalog_assets); it is
    /// empty otherwise.
    pub fn links(&self) -> &[String] {
        &self.links
    }

    /// Records a referenced link target (a `link:`/`mailto:` macro or an
    /// autolinked bare URL or email address) in document order.
    pub(crate) fn register_link(&mut self, target: String) {
        self.links.push(target);
    }

    /// Records that the AsciiDoc file named by `key` was included into this
    /// document.
    ///
    /// `key` is the include target relative to the outermost document, with its
    /// AsciiDoc extension removed (e.g. `other-chapters`). `full` is `true`
    /// when the entire file was included and `false` when only a
    /// `lines`/`tag(s)` selection of it was.
    ///
    /// A file included in full at least once is recorded as full even if it was
    /// also included partially (a full include always carries every anchor
    /// across), matching Asciidoctor.
    pub(crate) fn register_include(&mut self, key: &str, full: bool) {
        self.includes
            .entry(key.to_string())
            .and_modify(|existing| *existing |= full)
            .or_insert(full);
    }

    /// Returns `true` if the file named by `key` (an include target relative to
    /// the outermost document, without its AsciiDoc extension) was included
    /// into this document *in full* — i.e. at least one `include::`
    /// directive merged the whole file, rather than only a `lines`/`tag(s)`
    /// portion of it.
    ///
    /// Returns `false` if the file was only ever partially included, or was not
    /// included at all.
    pub fn include_is_full(&self, key: &str) -> bool {
        self.includes.get(key).copied().unwrap_or(false)
    }

    /// Returns `true` if the file named by `key` (an include target relative to
    /// the outermost document, without its AsciiDoc extension) was included
    /// into this document, whether in full or only partially.
    pub fn was_included(&self, key: &str) -> bool {
        self.includes.contains_key(key)
    }

    /// Removes and returns the current footnote list, leaving an empty list
    /// behind. Used to give a nested document (an AsciiDoc table cell) its own
    /// footnote registry so its footnotes are not shared with the enclosing
    /// document.
    pub(crate) fn take_footnotes(&mut self) -> TakenFootnotes {
        TakenFootnotes {
            entries: std::mem::take(&mut self.footnotes),
            ids: std::mem::take(&mut self.footnote_ids),
        }
    }

    /// Restores a previously-[taken](Self::take_footnotes) footnote list,
    /// discarding any footnotes registered in the meantime.
    pub(crate) fn restore_footnotes(&mut self, footnotes: TakenFootnotes) {
        self.footnotes = footnotes.entries;
        self.footnote_ids = footnotes.ids;
    }

    /// Removes and returns the footnotes registered since `checkpoint` was
    /// [taken](Self::checkpoint), for
    /// [`put_back_footnotes`](Self::put_back_footnotes).
    pub(crate) fn take_footnotes_since(&mut self, checkpoint: CatalogCheckpoint) -> TakenFootnotes {
        let ids = self.footnote_ids.clone();

        self.footnote_ids
            .retain(|_, position| *position < checkpoint.footnotes);

        TakenFootnotes {
            entries: self.footnotes.split_off(checkpoint.footnotes),
            ids,
        }
    }

    /// Puts back the footnotes that were
    /// [taken](Self::take_footnotes_since), below the ones that are left.
    pub(crate) fn put_back_footnotes(&mut self, mut taken: TakenFootnotes) {
        self.footnotes.append(&mut taken.entries);
        self.footnote_ids = taken.ids;
    }

    /// Returns copies of the footnotes, images, and links registered since
    /// `checkpoint` was [taken](Self::checkpoint).
    pub(crate) fn assets_since(&self, checkpoint: CatalogCheckpoint) -> CatalogAssets {
        CatalogAssets {
            footnotes: self
                .footnotes
                .iter()
                .skip(checkpoint.footnotes)
                .cloned()
                .collect(),
            images: self
                .images
                .iter()
                .skip(checkpoint.images)
                .cloned()
                .collect(),
            links: self.links.iter().skip(checkpoint.links).cloned().collect(),
        }
    }

    /// Replaces the footnotes, images, and links registered between the two
    /// checkpoints by `assets`, which come from substituting the same text
    /// again.
    ///
    /// If `has_same_footnotes` is false, the footnotes in `assets` have numbers
    /// of their own. They are then added at the end, and the earlier ones stay,
    /// since something may refer to them.
    pub(crate) fn replace_assets(
        &mut self,
        from: CatalogCheckpoint,
        to: CatalogCheckpoint,
        assets: CatalogAssets,
        has_same_footnotes: bool,
    ) {
        self.images.splice(from.images..to.images, assets.images);
        self.links.splice(from.links..to.links, assets.links);

        if has_same_footnotes {
            self.footnotes
                .splice(from.footnotes..to.footnotes, assets.footnotes);
        } else {
            for footnote in assets.footnotes {
                self.register_footnote(footnote);
            }
        }
    }

    /// Records how many IDs, footnotes, images, and links have been
    /// registered so far, so that a speculative parse can later discard
    /// anything it registers (see [`roll_back`](Self::roll_back)).
    pub(crate) fn checkpoint(&self) -> CatalogCheckpoint {
        CatalogCheckpoint {
            registered_ids: self.registered_ids.len(),
            footnotes: self.footnotes.len(),
            images: self.images.len(),
            links: self.links.len(),
        }
    }

    /// Discards any IDs, footnotes, images, and links registered since
    /// `checkpoint` was [taken](Self::checkpoint).
    pub(crate) fn roll_back(&mut self, checkpoint: CatalogCheckpoint) {
        if self.registered_ids.len() > checkpoint.registered_ids {
            for id in self.registered_ids.split_off(checkpoint.registered_ids) {
                self.title_reftexts.remove(&id);
                self.converted_titles.remove(&id);

                if let Some(entry) = self.refs.remove(&id)
                    && let Some(reftext) = entry.reftext
                    && self.reftext_to_id.get(&reftext) == Some(&id)
                {
                    self.reftext_to_id.remove(&reftext);
                }
            }

            // A suffix recorded as taken may be free again. The record is only
            // a shortcut, so start each search over.
            self.unique_id_next_suffix.clear();
        }

        if self.footnotes.len() > checkpoint.footnotes {
            for footnote in self.footnotes.split_off(checkpoint.footnotes) {
                // Forget the ID only if this footnote is the one that claimed
                // it: an ID first registered before the checkpoint still
                // names that earlier footnote.
                if let Some(id) = footnote.id
                    && self
                        .footnote_ids
                        .get(&id)
                        .is_some_and(|&position| position >= checkpoint.footnotes)
                {
                    self.footnote_ids.remove(&id);
                }
            }
        }

        self.images.truncate(checkpoint.images);
        self.links.truncate(checkpoint.links);
    }
}

/// A footnote list [taken](Catalog::take_footnotes) out of a [`Catalog`],
/// together with its ID index, so that it can be
/// [restored](Catalog::restore_footnotes) without rebuilding the index.
#[derive(Debug)]
pub(crate) struct TakenFootnotes {
    /// The footnotes, in document order.
    pub(crate) entries: Vec<FootnoteEntry>,

    /// See [`Catalog::footnote_ids`].
    ids: HashMap<String, usize>,
}

/// The lengths of the [`Catalog`]'s append-only records at some point in the
/// parse. See [`Catalog::checkpoint`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct CatalogCheckpoint {
    registered_ids: usize,
    footnotes: usize,
    images: usize,
    links: usize,
}

/// What a piece of text registered in a [`Catalog`]. See
/// [`Catalog::assets_since`].
#[derive(Debug, Default)]
pub(crate) struct CatalogAssets {
    pub(crate) footnotes: Vec<FootnoteEntry>,
    images: Vec<ImageReference>,
    links: Vec<String>,
}

impl CatalogAssets {
    /// Reports whether these have as many footnotes, with the same IDs, as
    /// `earlier`.
    pub(crate) fn has_same_footnotes(&self, earlier: &Self) -> bool {
        self.footnotes
            .iter()
            .map(|footnote| &footnote.id)
            .eq(earlier.footnotes.iter().map(|footnote| &footnote.id))
    }
}

/// A footnote registered while substituting the inline `footnote:[…]` macro.
///
/// A footnote is defined at the location of its reference, but its text is
/// extracted to an item in the document's footnote list. The same footnote can
/// be referenced from multiple locations by assigning it an ID at the first
/// occurrence and repeating that ID (with empty text) afterward; only the
/// defining occurrence produces a `FootnoteEntry`.
#[derive(Clone, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub struct FootnoteEntry {
    /// The footnote's number, assigned in document order via the
    /// `footnote-number` counter. Normally a consecutive integer (`1`, `2`, …),
    /// but stored as a string because the counter honors any seed the document
    /// sets (e.g. `:footnote-number: z` yields `aa`, `ab`, … as Asciidoctor
    /// does).
    pub index: String,

    /// The optional ID assigned to this footnote (the target of the macro, e.g.
    /// `disclaimer` in `footnote:disclaimer[…]`). `None` for an anonymous
    /// footnote.
    pub id: Option<String>,

    /// The already-substituted text of the footnote. When the footnote contains
    /// cross-references, this reflects the unresolved fallback rendering until
    /// the document's references are resolved, after which it reflects the
    /// resolved links; it is always clean, user-facing text.
    pub text: String,

    /// Deferred cross-references discovered in the footnote text, awaiting
    /// resolution. `None` for the common case of a footnote with no
    /// cross-references.
    pub(crate) deferred: Option<Box<FootnoteDeferred>>,

    /// The location of this footnote's defining occurrence, as a
    /// `(byte offset, byte length)` pair into the document source, used to
    /// anchor a cross-reference warning at the footnote rather than at the
    /// whole document. The range spans the enclosing content the footnote was
    /// written in (paragraph granularity, matching how a non-footnote
    /// reference is anchored at its `Content`).
    ///
    /// `None` when the defining occurrence is not locatable in the document
    /// source: a footnote defined while substituting a privately-owned
    /// sub-source (a Markdown-style blockquote, an AsciiDoc table cell) indexes
    /// that owned source, which is not contiguous in the document, so storing
    /// its offset would misplace the warning. Resolution falls back to the
    /// whole-document span in that case.
    pub(crate) location: Option<(usize, usize)>,
}

impl FootnoteEntry {
    /// Resolves any cross-references embedded in this footnote's text using
    /// `resolver`, then rebuilds [`text`](Self::text) from the resolved state.
    /// Any unresolved target is reported in `warnings`.
    ///
    /// A footnote's text is extracted out of the block it was defined in, so
    /// the warning is anchored using the footnote's recorded
    /// [`location`](Self::location) — the enclosing content it was written in —
    /// reconstructed as a sub-span of `document_source`. When no location was
    /// recorded (a footnote defined inside an owned sub-source, whose offset
    /// does not map to the document), the warning falls back to the whole
    /// `document_source` span.
    ///
    /// A footnote with no cross-references is left untouched.
    ///
    /// `folded` is the **tree's** rendering of this footnote, folded from the
    /// defining occurrence's own subtree by the content that holds it (see
    /// `Content::collect_folded_footnotes`) and handed here by the resolution
    /// sweep. When it is present it *is* the rendering, and the placeholder
    /// template is not rendered at all.
    ///
    /// Exactly one of the two runs, mirroring the same choice
    /// `Content::resolve_references` makes between folding its tree and
    /// rendering its template — and for the same reason, which is not
    /// efficiency: a renderer is a host-supplied trait object, so a stateful
    /// one would see every callback for this footnote twice if both ran and one
    /// answer were discarded.
    ///
    /// `None` is the template path. It used to have a live class of footnote
    /// behind it — one defined in a **section heading**, whose content was
    /// resolved by the document-order title pass rather than by
    /// `Content::resolve_references` and so went unfolded here — but the
    /// title pass now collects its own folds too (see
    /// `title_refs::ResolvedTitles::install`'s `collect_own_folded_footnotes`
    /// call), and an instrumented run of the whole suite (5,477 tests,
    /// `--test-threads=1`) found `folded: None` reached exactly once: this
    /// module's own
    /// `a_footnote_folds_when_given_one_and_renders_its_template_otherwise`,
    /// which builds a bare `FootnoteEntry` by hand precisely to exercise this
    /// arm. No production parse takes it. It is kept regardless — a footnote
    /// whose defining content retained no render attributes would still land
    /// here, and rendering its template is the honest answer to that, better
    /// than leaving the parse-time fallback standing as though resolution
    /// had never run.
    pub(crate) fn resolve_references<'src>(
        &mut self,
        resolver: &dyn crate::parser::ReferenceResolver,
        renderer: &dyn InlineRenderer,
        warnings: &mut crate::parser::ReferenceWarnings<'src>,
        document_source: crate::Span<'src>,
        folded: Option<String>,
    ) {
        if let Some(deferred) = self.deferred.as_mut() {
            let source = match self.location {
                Some((offset, len)) => document_source.slice(offset..offset + len),
                None => document_source,
            };
            deferred.resolve(resolver, warnings, source);

            self.text = match folded {
                Some(folded) => folded,
                None => deferred.render(renderer),
            };
        }
    }
}

/// Indexes folded footnote renderings by footnote index, for a resolution pass
/// about to install them.
///
/// The pass collects `(index, text)` pairs from every content it walks (see
/// `ReferenceWarnings::footnote_texts`) and then needs them keyed, because it
/// installs while iterating footnotes rather than while iterating contents.
pub(crate) fn folds_by_index(texts: Vec<(String, String)>) -> BTreeMap<String, String> {
    texts.into_iter().collect()
}

impl std::fmt::Debug for FootnoteEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The deferred cross-reference state is an internal implementation
        // detail, omitted unless present so that the (very common)
        // cross-reference-free footnote debugs as a plain field set.
        let mut s = f.debug_struct("FootnoteEntry");
        s.field("index", &self.index);
        s.field("id", &self.id);
        s.field("text", &self.text);

        if let Some(deferred) = self.deferred.as_ref() {
            s.field("deferred", deferred);
        }

        s.finish()
    }
}

impl std::fmt::Debug for Catalog {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_struct("Catalog")
            .field("refs", &DebugHashMapFrom(&self.refs))
            .field("reftext_to_id", &DebugHashMapFrom(&self.reftext_to_id))
            .field("footnotes", &self.footnotes)
            .field("images", &self.images)
            .field("links", &self.links)
            .field("includes", &DebugHashMapFrom(&self.includes))
            .finish()
    }
}

/// A reference to an image asset recorded in the document
/// [`Catalog`](Catalog::images) when `catalog_assets` is enabled.
///
/// Mirrors Asciidoctor's `Document::ImageReference`: it pairs the image
/// [`target`](Self::target) with the value of the `imagesdir` attribute in
/// effect where the image was referenced.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ImageReference {
    /// The image target as written in the macro, after attribute references in
    /// the target have been substituted (e.g. `fixtures/dot.gif`).
    pub target: String,

    /// The value of the `imagesdir` document attribute at the point of
    /// reference, or `None` when it was unset.
    pub imagesdir: Option<String>,
}

impl std::fmt::Display for ImageReference {
    /// Displays the image reference as its [`target`](Self::target), mirroring
    /// Asciidoctor's `ImageReference#to_s`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.target)
    }
}

/// Type of referenceable element in the document.
///
/// This enum is `non_exhaustive`: further reference types may be recognized as
/// the parser grows, so a host matching on it needs a catch-all arm.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum RefType {
    /// Standard anchor element (`[[id]]` or `[[id,reftext]]`).
    Anchor,

    /// Section heading that can be referenced.
    Section,

    /// Bibliography reference (`[[[id]]]` or `[[[id,reftext]]]`).
    Bibliography,
}

impl std::fmt::Debug for RefType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Anchor => f.write_str("RefType::Anchor"),
            Self::Section => f.write_str("RefType::Section"),
            Self::Bibliography => f.write_str("RefType::Bibliography"),
        }
    }
}

/// Entry in the document catalog representing a referenceable element.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct RefEntry {
    /// The unique identifier for this element.
    pub id: String,

    /// Reference text for this element (explicit or computed).
    ///
    /// This is rendered inline content, as a cross reference writes it into
    /// its link: a title with its substitutions applied, or an explicit
    /// reference text (a `reftext` attribute or the reftext of a block anchor)
    /// with the reference-text substitutions applied — special characters,
    /// quotes, and replacements. The reference text of an inline anchor is
    /// taken from the content of the block it is written in, so it carries the
    /// substitutions that block applies.
    pub reftext: Option<String>,

    /// Type of referenceable element.
    pub ref_type: RefType,

    /// The signifier and number used to build `full`/`short`
    /// [`xrefstyle`](crate::parser::XrefStyle) cross-reference text for this
    /// target. Present only for a numbered section, a chapter (numbered or not;
    /// an unnumbered one's signifier only emphasizes its title), or a captioned
    /// block that has no explicit reftext; `None` for every other element
    /// (plain anchors, bibliography entries, other unnumbered sections, and
    /// targets carrying an explicit reftext, for which `xrefstyle` formatting
    /// does not apply).
    pub signifier: Option<XrefSignifier>,
}

/// Error that occurs when attempting to register a duplicate ID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DuplicateIdError(pub(crate) String);

impl std::fmt::Display for DuplicateIdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ID '{}' already registered", self.0)
    }
}

impl std::error::Error for DuplicateIdError {}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing, clippy::unwrap_used)]

    use super::*;

    /// Both arms of the fold-or-template choice in
    /// [`FootnoteEntry::resolve_references`], pinned directly.
    ///
    /// The fold arm is what every footnote in the crate takes — measured, 55 of
    /// 55 across the suite once the document-order title pass began collecting
    /// folds too. That leaves the template arm with no *parse* that reaches it,
    /// which is exactly why it is worth a unit test rather than a deletion: it
    /// is unreachable by measurement, not by construction. A footnote whose
    /// defining content retained no render attributes would still land here,
    /// and rendering its template is the honest answer to that — better than
    /// leaving the parse-time fallback standing as though resolution had never
    /// run.
    ///
    /// An empty cross-reference list keeps the subject to the choice itself:
    /// `resolve` has nothing to do, so what `text` ends up holding is decided
    /// by the arm and nothing else.
    #[test]
    fn a_footnote_folds_when_given_one_and_renders_its_template_otherwise() {
        use crate::{
            Span,
            content::{FootnoteDeferred, XrefTemplatePiece},
            parser::{CatalogResolver, HtmlInlineRenderer, ReferenceWarnings},
        };

        fn footnote() -> FootnoteEntry {
            FootnoteEntry {
                index: "1".to_string(),
                id: None,
                text: "the parse-time fallback".to_string(),
                deferred: Some(Box::new(FootnoteDeferred::new(
                    vec![XrefTemplatePiece::Literal("the template".to_string())],
                    vec![],
                    crate::Parser::default().render_snapshot(),
                ))),
                location: None,
            }
        }

        let renderer = HtmlInlineRenderer::new();
        let source = Span::new("irrelevant");

        // The crate's own resolver over an empty catalog, rather than a stub:
        // the empty cross-reference list below means it is never consulted, and
        // a stub written for that would be dead code of this test's own making.
        let catalog = Catalog::new();
        let resolver = CatalogResolver::new(&catalog);

        let mut folded = footnote();
        let mut warnings = ReferenceWarnings::default();
        folded.resolve_references(
            &resolver,
            &renderer,
            &mut warnings,
            source,
            Some("the tree's fold".to_string()),
        );

        assert_eq!(
            folded.text, "the tree's fold",
            "a footnote handed the tree's answer must render that, not its template"
        );

        let mut templated = footnote();
        let mut warnings = ReferenceWarnings::default();
        templated.resolve_references(&resolver, &renderer, &mut warnings, source, None);

        assert_eq!(
            templated.text, "the template",
            "a footnote no pass folded must fall back to its placeholder template, \
             not keep the parse-time text"
        );
    }

    #[test]
    fn new_catalog_is_empty() {
        let catalog = Catalog::new();
        assert!(catalog.is_empty());
        assert_eq!(catalog.len(), 0);
    }

    #[test]
    fn register_ref_success() {
        let mut catalog = Catalog::new();

        let result = catalog.register_ref("test-id", Some("Test Reference"), RefType::Anchor);

        assert!(result.is_ok());
        assert_eq!(catalog.len(), 1);
        assert!(catalog.contains_id("test-id"));
    }

    #[test]
    fn register_duplicate_id_fails() {
        let mut catalog = Catalog::new();

        // Register first reference.
        catalog
            .register_ref("test-id", Some("First"), RefType::Anchor)
            .unwrap();

        // Attempt to register duplicate.
        let result = catalog.register_ref("test-id", Some("Second"), RefType::Section);

        let error = result.unwrap_err();
        assert_eq!(error.0, "test-id");
    }

    #[test]
    fn generate_and_register_unique_id() {
        let mut catalog = Catalog::new();

        // Test with available ID.
        let id1 = catalog.generate_and_register_unique_id(
            "available",
            Some("Available Ref"),
            RefType::Anchor,
            "-",
        );
        assert_eq!(id1, "available");
        assert!(catalog.contains_id("available"));
        assert_eq!(catalog.resolve_id("Available Ref"), Some("available"));

        // Test with taken IDs.
        catalog
            .register_ref("taken", None, RefType::Anchor)
            .unwrap();
        catalog
            .register_ref("taken-2", None, RefType::Anchor)
            .unwrap();

        let id2 = catalog.generate_and_register_unique_id("taken", None, RefType::Section, "-");
        assert_eq!(id2, "taken-3");
        assert!(catalog.contains_id("taken-3"));
    }

    /// Resuming the suffix search where the last one for the same prefix left
    /// off must still skip a suffix registered explicitly in the meantime,
    /// and must keep separate counts per separator (issue #1440).
    #[test]
    fn generate_unique_id_resumes_without_reusing_a_taken_suffix() {
        let mut catalog = Catalog::new();
        let generate = |catalog: &mut Catalog, separator: &str| {
            catalog.generate_and_register_unique_id("a", None, RefType::Section, separator)
        };

        assert_eq!(generate(&mut catalog, "_"), "a");
        assert_eq!(generate(&mut catalog, "_"), "a_2");

        catalog.register_ref("a_3", None, RefType::Anchor).unwrap();
        catalog.register_ref("a_5", None, RefType::Anchor).unwrap();

        assert_eq!(generate(&mut catalog, "_"), "a_4");
        assert_eq!(generate(&mut catalog, "_"), "a_6");
        assert_eq!(generate(&mut catalog, "-"), "a-2");
        assert_eq!(generate(&mut catalog, "_"), "a_7");
        assert_eq!(generate(&mut catalog, "-"), "a-3");
    }

    /// The bookkeeping that makes the suffix search resume takes no part in
    /// equality: two catalogs holding the same refs are equal however they
    /// were built (issue #1440).
    #[test]
    fn unique_id_bookkeeping_does_not_affect_equality() {
        let mut generated = Catalog::new();
        generated.generate_and_register_unique_id("a", None, RefType::Section, "_");
        generated.generate_and_register_unique_id("a", None, RefType::Section, "_");

        let mut registered = Catalog::new();
        registered
            .register_ref("a", None, RefType::Section)
            .unwrap();
        registered
            .register_ref("a_2", None, RefType::Section)
            .unwrap();

        assert_eq!(generated, registered);
    }

    #[test]
    fn same_document_id_matches_by_id_then_by_reftext() {
        let mut catalog = Catalog::new();
        catalog
            .register_ref("later", Some("The Later Section"), RefType::Section)
            .unwrap();

        // A direct ID match wins even when it also happens to be a reftext.
        assert_eq!(catalog.same_document_id("later"), Some("later".to_string()));

        // A natural (reference-text) match is the fallback.
        assert_eq!(
            catalog.same_document_id("The Later Section"),
            Some("later".to_string())
        );

        // Neither: no same-document target at all.
        assert_eq!(catalog.same_document_id("nonexistent"), None);
    }

    #[test]
    fn set_reftext_overwrites_and_reindexes() {
        let mut catalog = Catalog::new();
        catalog
            .register_ref("s1", Some("Old Text"), RefType::Section)
            .unwrap();

        catalog.set_reftext("s1", "New Text".to_string());

        assert_eq!(
            catalog.entry("s1").unwrap().reftext,
            Some("New Text".to_string())
        );

        // The reverse lookup follows the new text...
        assert_eq!(catalog.resolve_id("New Text"), Some("s1"));

        // ...and the stale reverse entry for the old text is gone, since it
        // still pointed at this same id.
        assert_eq!(catalog.resolve_id("Old Text"), None);
    }

    #[test]
    fn set_reftext_is_a_no_op_for_an_unregistered_id() {
        let mut catalog = Catalog::new();
        catalog.set_reftext("missing", "Text".to_string());
        assert!(!catalog.contains_id("missing"));
    }

    #[test]
    fn set_reftext_on_an_entry_with_no_previous_reftext_just_installs_it() {
        // No `previous` reftext at all — the reverse-lookup handoff has
        // nothing to do, since there was never a stale entry pointing at
        // `id` to begin with.
        let mut catalog = Catalog::new();
        catalog.register_ref("s1", None, RefType::Section).unwrap();

        catalog.set_reftext("s1", "New Text".to_string());

        assert_eq!(
            catalog.entry("s1").unwrap().reftext,
            Some("New Text".to_string())
        );
        assert_eq!(catalog.resolve_id("New Text"), Some("s1"));
    }

    #[test]
    fn set_reftext_keeps_a_duplicate_reftexts_original_owner() {
        // Two sections that happen to share a reftext: the reverse lookup
        // keeps pointing at whichever registered first, matching
        // `register_ref`'s own duplicate handling. Overwriting the *first*
        // section's reftext to something else must not drag that shared
        // entry away from the second section, which still legitimately owns
        // it.
        let mut catalog = Catalog::new();
        catalog
            .register_ref("first", Some("Shared"), RefType::Section)
            .unwrap();
        catalog
            .register_ref("second", Some("Shared"), RefType::Section)
            .unwrap();

        catalog.set_reftext("first", "Unique".to_string());

        assert_eq!(catalog.resolve_id("Shared"), Some("second"));
        assert_eq!(catalog.resolve_id("Unique"), Some("first"));
    }

    #[test]
    fn entry() {
        let mut catalog = Catalog::new();

        catalog
            .register_ref("test-id", Some("Test Reference"), RefType::Bibliography)
            .unwrap();

        let entry = catalog.entry("test-id").unwrap();
        assert_eq!(entry.id, "test-id");
        assert_eq!(entry.reftext, Some("Test Reference".to_string()));
        assert_eq!(entry.ref_type, RefType::Bibliography);

        assert!(catalog.entry("nonexistent").is_none());
    }

    #[test]
    fn enumerate_ids_and_entries() {
        let mut catalog = Catalog::new();

        catalog
            .register_ref("intro", Some("Introduction"), RefType::Section)
            .unwrap();
        catalog
            .register_ref("fig-1", None, RefType::Anchor)
            .unwrap();

        // `ids()` enumerates every registered ID, sorted by ID.
        let ids: Vec<&str> = catalog.ids().collect();
        assert_eq!(ids, vec!["fig-1", "intro"]);

        // `entries()` pairs each ID with its full entry.
        let entries: Vec<(&str, &RefEntry)> = catalog.entries().collect();
        assert_eq!(entries.len(), 2);

        let (fig_id, fig_entry) = entries.iter().find(|(id, _)| *id == "fig-1").unwrap();
        assert_eq!(*fig_id, "fig-1");
        assert_eq!(fig_entry.id, "fig-1");
        assert_eq!(fig_entry.reftext, None);
        assert_eq!(fig_entry.ref_type, RefType::Anchor);

        let (_, intro_entry) = entries.iter().find(|(id, _)| *id == "intro").unwrap();
        assert_eq!(intro_entry.reftext, Some("Introduction".to_string()));
        assert_eq!(intro_entry.ref_type, RefType::Section);
    }

    #[test]
    fn ids_and_entries_are_sorted_regardless_of_registration_order() {
        // Register IDs out of sorted order; `ids()`/`entries()` must still
        // yield them sorted, so output derived from the catalog is
        // reproducible across process runs.
        let mut catalog = Catalog::new();

        for id in ["zebra", "apple", "mango", "banana"] {
            catalog.register_ref(id, None, RefType::Anchor).unwrap();
        }

        let ids: Vec<&str> = catalog.ids().collect();
        assert_eq!(ids, vec!["apple", "banana", "mango", "zebra"]);

        let entry_ids: Vec<&str> = catalog.entries().map(|(id, _)| id).collect();
        assert_eq!(entry_ids, vec!["apple", "banana", "mango", "zebra"]);
    }

    #[test]
    fn resolve_id() {
        let mut catalog = Catalog::new();

        catalog
            .register_ref("anchor1", Some("Reference Text"), RefType::Anchor)
            .unwrap();

        catalog
            .register_ref("anchor2", Some("Another Reference"), RefType::Section)
            .unwrap();

        assert_eq!(catalog.resolve_id("Reference Text"), Some("anchor1"));
        assert_eq!(catalog.resolve_id("Another Reference"), Some("anchor2"));
        assert_eq!(catalog.resolve_id("Nonexistent"), None);
    }

    #[test]
    fn resolve_id_first_wins_on_duplicates() {
        let mut catalog = Catalog::new();

        // Register two different IDs with same reftext.
        catalog
            .register_ref("first", Some("Same Text"), RefType::Anchor)
            .unwrap();

        catalog
            .register_ref("second", Some("Same Text"), RefType::Section)
            .unwrap();

        assert_eq!(catalog.resolve_id("Same Text"), Some("first"));
    }

    #[test]
    fn register_include_records_full_and_partial() {
        let mut catalog = Catalog::new();

        // An unregistered file is neither included nor full.
        assert!(!catalog.was_included("tigers"));
        assert!(!catalog.include_is_full("tigers"));

        catalog.register_include("tigers", false);
        assert!(catalog.was_included("tigers"));
        assert!(!catalog.include_is_full("tigers"));

        catalog.register_include("lions", true);
        assert!(catalog.was_included("lions"));
        assert!(catalog.include_is_full("lions"));
    }

    #[test]
    fn a_full_include_wins_over_a_partial_one_in_either_order() {
        // partial then full → full
        let mut catalog = Catalog::new();
        catalog.register_include("tigers", false);
        catalog.register_include("tigers", true);
        assert!(catalog.include_is_full("tigers"));

        // full then partial → still full
        let mut catalog = Catalog::new();
        catalog.register_include("tigers", true);
        catalog.register_include("tigers", false);
        assert!(catalog.include_is_full("tigers"));

        // partial then partial → partial
        let mut catalog = Catalog::new();
        catalog.register_include("tigers", false);
        catalog.register_include("tigers", false);
        assert!(catalog.was_included("tigers"));
        assert!(!catalog.include_is_full("tigers"));
    }

    #[test]
    fn register_image_records_in_document_order() {
        let mut catalog = Catalog::new();
        assert!(catalog.images().is_empty());

        catalog.register_image("fixtures/dot.gif".to_string(), None);
        catalog.register_image("logo.png".to_string(), Some("images".to_string()));

        let images = catalog.images();
        assert_eq!(images.len(), 2);

        // The first image carries no `imagesdir`; `to_string`/`Display` yields
        // the bare target.
        assert_eq!(images[0].target, "fixtures/dot.gif");
        assert_eq!(images[0].imagesdir, None);
        assert_eq!(images[0].to_string(), "fixtures/dot.gif");

        // The second records the `imagesdir` in effect at the reference.
        assert_eq!(images[1].target, "logo.png");
        assert_eq!(images[1].imagesdir, Some("images".to_string()));
        assert_eq!(images[1].to_string(), "logo.png");
    }

    #[test]
    fn register_link_records_in_document_order() {
        let mut catalog = Catalog::new();
        assert!(catalog.links().is_empty());

        catalog.register_link("https://example.org".to_string());
        catalog.register_link("mailto:fred@example.com".to_string());

        assert_eq!(
            catalog.links(),
            ["https://example.org", "mailto:fred@example.com"]
        );
    }

    fn named_footnote(index: &str, id: Option<&str>) -> FootnoteEntry {
        FootnoteEntry {
            index: index.to_string(),
            id: id.map(str::to_string),
            text: format!("footnote {index}"),
            deferred: None,
            location: None,
        }
    }

    fn footnote_index(catalog: &Catalog, id: &str) -> Option<String> {
        catalog.footnote_with_id(id).map(|f| f.index.clone())
    }

    #[test]
    fn footnote_with_id_first_wins_on_duplicates() {
        let mut catalog = Catalog::new();

        catalog.register_footnote(named_footnote("1", None));
        catalog.register_footnote(named_footnote("2", Some("dup")));
        catalog.register_footnote(named_footnote("3", Some("other")));
        catalog.register_footnote(named_footnote("4", Some("dup")));

        assert_eq!(footnote_index(&catalog, "dup").as_deref(), Some("2"));
        assert_eq!(footnote_index(&catalog, "other").as_deref(), Some("3"));
        assert!(catalog.footnote_with_id("missing").is_none());
        assert_eq!(catalog.footnotes().len(), 4);
    }

    #[test]
    fn roll_back_forgets_only_footnote_ids_registered_after_the_checkpoint() {
        let mut catalog = Catalog::new();

        catalog.register_footnote(named_footnote("1", Some("before")));
        let checkpoint = catalog.checkpoint();

        catalog.register_footnote(named_footnote("2", Some("before")));
        catalog.register_footnote(named_footnote("3", Some("after")));
        catalog.register_footnote(named_footnote("4", None));
        assert_eq!(footnote_index(&catalog, "after").as_deref(), Some("3"));

        catalog.roll_back(checkpoint);

        assert_eq!(catalog.footnotes().len(), 1);
        assert_eq!(footnote_index(&catalog, "before").as_deref(), Some("1"));
        assert!(catalog.footnote_with_id("after").is_none());

        // An ID forgotten by the roll-back can be claimed afresh.
        catalog.register_footnote(named_footnote("5", Some("after")));
        assert_eq!(footnote_index(&catalog, "after").as_deref(), Some("5"));
    }

    #[test]
    fn roll_back_forgets_only_ids_registered_after_the_checkpoint() {
        // Pinned directly because no parse reaches it now: the only content a
        // look-ahead substituted that could register an ID was a block title
        // or a single-quoted attribute value, and neither registers one any
        // more. That is unreachable by measurement, not by construction (see
        // the note on this module's first test), so a look-ahead that one day
        // does register an ID still has it withdrawn.
        let mut catalog = Catalog::new();

        catalog
            .register_ref("before", Some("Shared"), RefType::Anchor)
            .unwrap();
        catalog.generate_and_register_unique_id("_sec", None, RefType::Section, "_");
        catalog.generate_and_register_unique_id("_sec", None, RefType::Section, "_");
        let checkpoint = catalog.checkpoint();

        // An ID with a reference text of its own, one with none, and one
        // whose reference text an earlier ID already claimed.
        catalog
            .register_ref("owned", Some("Owned"), RefType::Anchor)
            .unwrap();
        catalog
            .register_ref("plain", None, RefType::Anchor)
            .unwrap();
        catalog
            .register_ref("shared", Some("Shared"), RefType::Anchor)
            .unwrap();

        assert_eq!(
            catalog.generate_and_register_unique_id("_sec", None, RefType::Section, "_"),
            "_sec_3"
        );

        catalog.roll_back(checkpoint);

        assert_eq!(
            catalog.ids().collect::<Vec<_>>(),
            ["_sec", "_sec_2", "before"]
        );
        assert_eq!(catalog.resolve_id("Owned"), None);

        // The earlier ID keeps the reference text the later one shared.
        assert_eq!(catalog.resolve_id("Shared"), Some("before"));

        // An ID, and a suffix, forgotten by the roll-back can be claimed
        // afresh.
        assert!(catalog.register_ref("owned", None, RefType::Anchor).is_ok());
        assert_eq!(
            catalog.generate_and_register_unique_id("_sec", None, RefType::Section, "_"),
            "_sec_3"
        );
    }

    #[test]
    fn take_and_restore_footnotes_carry_the_id_index() {
        let mut catalog = Catalog::new();
        catalog.register_footnote(named_footnote("1", Some("outer")));

        let saved = catalog.take_footnotes();
        assert!(catalog.footnotes().is_empty());
        assert!(catalog.footnote_with_id("outer").is_none());

        catalog.register_footnote(named_footnote("2", Some("inner")));
        let inner = catalog.take_footnotes();
        assert_eq!(inner.entries.len(), 1);

        catalog.restore_footnotes(saved);
        assert_eq!(footnote_index(&catalog, "outer").as_deref(), Some("1"));
        assert!(catalog.footnote_with_id("inner").is_none());
    }

    #[test]
    fn duplicate_id_error_impl_display() {
        let did_error = DuplicateIdError("foo".to_string());
        assert_eq!(did_error.to_string(), "ID 'foo' already registered");
    }

    #[test]
    fn ref_type_impl_debug() {
        assert_eq!(format!("{:#?}", RefType::Anchor), "RefType::Anchor");
        assert_eq!(format!("{:#?}", RefType::Section), "RefType::Section");

        assert_eq!(
            format!("{:#?}", RefType::Bibliography),
            "RefType::Bibliography"
        );
    }
}
