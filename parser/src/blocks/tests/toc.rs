use std::ops::Deref;

use crate::{blocks::ContentModel, tests::prelude::*, warnings::MatchAndWarnings};

#[test]
fn simplest_toc_macro() {
    let mut parser = Parser::default();

    let mi = crate::blocks::Block::parse(crate::Span::new("toc::[]"), &mut parser)
        .unwrap_if_no_warnings()
        .unwrap();

    assert_eq!(
        mi.item,
        Block::Toc(TocBlock {
            macro_attrlist: Attrlist {
                attributes: &[],
                anchor: None,
                source: Span {
                    data: "",
                    line: 1,
                    col: 7,
                    offset: 6,
                }
            },
            source: Span {
                data: "toc::[]",
                line: 1,
                col: 1,
                offset: 0,
            },
            title_source: None,
            title: None,
            anchor: None,
            anchor_reftext: None,
            attrlist: None,
        })
    );

    assert_eq!(
        mi.item.span(),
        Span {
            data: "toc::[]",
            line: 1,
            col: 1,
            offset: 0,
        }
    );

    assert_eq!(mi.item.content_model(), ContentModel::Empty);
    assert_eq!(mi.item.raw_context().deref(), "toc");
    assert_eq!(mi.item.resolved_context().deref(), "toc");

    // Exercise the remaining `Block::Toc` accessor delegations.
    assert!(mi.item.rendered_content().is_none());
    assert!(mi.item.declared_style().is_none());
    assert!(mi.item.title_source().is_none());
    assert!(mi.item.title().is_none());
    assert!(mi.item.caption().is_none());
    assert!(mi.item.number().is_none());
    assert!(mi.item.id().is_none());
    assert!(mi.item.roles().is_empty());
    assert!(mi.item.options().is_empty());
    assert!(mi.item.anchor().is_none());
    assert!(mi.item.anchor_reftext().is_none());
    assert!(mi.item.attrlist().is_none());
    assert_eq!(mi.item.substitution_group(), SubstitutionGroup::Normal);
}

#[test]
fn not_a_toc_macro_becomes_paragraph() {
    // `toc::foo[]` carries a target, which the `toc` block macro does not take,
    // so it is not recognized as a TOC block and falls through to a paragraph.
    let mut parser = Parser::default();

    let MatchAndWarnings { item: mi, warnings } =
        crate::blocks::Block::parse(crate::Span::new("toc::foo[]"), &mut parser);

    let mi = mi.unwrap();

    assert_eq!(warnings.len(), 1);
    assert_eq!(
        warnings[0].kind,
        WarningKind::UnknownBlockMacro {
            name: "toc".to_owned()
        }
    );

    assert_eq!(mi.item.raw_context().deref(), "paragraph");
}

#[test]
fn macro_attrlist_warning_is_surfaced() {
    // A warning raised while parsing the macro's attribute list (here, a
    // missing closing quote) is propagated even though the TOC block still
    // parses.
    let mut parser = Parser::default();

    let MatchAndWarnings { item: mi, warnings } =
        crate::blocks::Block::parse(crate::Span::new("toc::[blah,b=\"blap]"), &mut parser);

    let mi = mi.unwrap();
    assert_eq!(mi.item.raw_context().deref(), "toc");

    assert_eq!(
        warnings,
        vec![Warning {
            location: Span {
                data: "blah,b=\"blap",
                line: 1,
                col: 7,
                offset: 6,
            },
            kind: WarningKind::AttributeValueMissingTerminatingQuote,
        }]
    );
}

#[test]
fn parses_in_preamble() {
    // `toc::[]` on its own line parses to a block whose resolved context is
    // `toc`, rather than a paragraph containing the literal text `toc::[]`.
    let doc = Parser::default()
        .parse("= Article\n:toc: macro\n\npre\n\ntoc::[]\n\n== Section One\n\nbody\n");

    let toc_contexts: Vec<String> = doc
        .descendant_blocks()
        .map(|b| b.resolved_context().as_ref().to_string())
        .filter(|c| c == "toc")
        .collect();

    assert_eq!(toc_contexts, vec!["toc".to_string()]);
}

#[test]
fn block_title_overrides_toc_title() {
    // A block title above the macro is surfaced through `title()` so a backend
    // can use it to override `toc-title`.
    let doc = Parser::default().parse("= Article\n:toc: macro\n\n.Contents\ntoc::[]\n");

    let toc = doc
        .descendant_blocks()
        .find(|b| b.resolved_context().as_ref() == "toc")
        .unwrap();

    assert_eq!(toc.title(), Some("Contents"));
}

/// The macro's own attribute list and the one above the block act as one set
/// of attributes. Every expected value here is what Asciidoctor 2.0.26 gives
/// for the same source.
mod merged_attrlists {
    use pretty_assertions_sorted::assert_eq;

    use crate::{
        blocks::{Block, BlockSelector, FindBlocks, IsBlock},
        tests::prelude::*,
    };

    #[track_caller]
    fn check(source: &str, roles: &[&str], options: &[&str]) {
        let doc = Parser::default().parse(source);
        let block = doc
            .child_blocks()
            .find(|block| matches!(block, Block::Toc(_)))
            .unwrap();

        let Block::Toc(toc) = block else {
            unreachable!()
        };

        // `Block` must agree with the TOC block it wraps.
        assert_eq!(block.roles(), roles);
        assert_eq!(toc.roles(), roles);
        assert_eq!(block.options(), options);
        assert_eq!(toc.options(), options);

        for name in ["a", "b", "c", "o", "zed", ""] {
            assert_eq!(block.has_option(name), options.contains(&name), "{name}");
            assert_eq!(toc.has_option(name), options.contains(&name), "{name}");
        }
    }

    #[track_caller]
    fn check_id(source: &str, id: Option<&str>) {
        let doc = Parser::default().parse(source);
        let block = doc.child_blocks().next().unwrap();
        assert!(matches!(block, Block::Toc(_)));
        assert_eq!(block.id(), id, "{source}");
    }

    #[track_caller]
    fn check_title(source: &str, title: Option<&str>) {
        let doc = Parser::default().parse(source);
        let block = doc.child_blocks().next().unwrap();
        assert!(matches!(block, Block::Toc(_)));
        assert_eq!(block.title(), title, "{source}");
    }

    #[test]
    fn one_attrlist_only() {
        check("toc::[]", &[], &[]);
        check("toc::[role=r,opts=o]", &["r"], &["o"]);
        check("toc::[role=\"r1 r2\"]", &["r1", "r2"], &[]);
        check("[.a%o,role=b]\ntoc::[]", &["b", "a"], &["o"]);
    }

    #[test]
    fn macro_role_replaces_every_role_above() {
        check("[.q]\ntoc::[role=r]", &["r"], &[]);
        check("[.a,role=b]\ntoc::[role=c]", &["c"], &[]);
    }

    #[test]
    fn empty_macro_role_clears_the_roles_above() {
        check("[.q]\ntoc::[role=]", &[], &[]);
        check("[.q]\ntoc::[role=\"  \"]", &[], &[]);
    }

    #[test]
    fn none_macro_value_leaves_the_attrlist_above() {
        // An attribute whose value is `None` is skipped, not set.
        check("[.q]\ntoc::[role=None]", &["q"], &[]);
        check("[%a]\ntoc::[opts=None]", &[], &["a"]);
        check_id("[id=above]\ntoc::[id=None]", Some("above"));
        check_title(".Above\ntoc::[title=None]", Some("Above"));
    }

    #[test]
    fn options_of_both_attrlists_apply() {
        check("[%a]\ntoc::[opts=b]", &[], &["a", "b"]);
        check("[%a]\ntoc::[options=\"b, c\"]", &[], &["a", "b", "c"]);
        check("[%a]\ntoc::[opts=\"b,a\"]", &[], &["a", "b"]);
        check("[%a]\ntoc::[opts=]", &[], &["a"]);
    }

    #[test]
    fn no_shorthand_in_the_macro() {
        check("toc::[.r#i%o]", &[], &[]);
        check("[.q%a]\ntoc::[.r%o]", &["q"], &["a"]);
        check_id("toc::[#i]", None);
        check_id("[#above]\ntoc::[#i]", Some("above"));
    }

    #[test]
    fn attribute_references_in_the_macro() {
        check(
            ":r: zed\n\n[.q]\ntoc::[role={r},opts={r}]",
            &["zed"],
            &["zed"],
        );
    }

    #[test]
    fn macro_id_wins_over_the_ones_above() {
        check_id("toc::[id=mid]", Some("mid"));
        check_id("[[above]]\ntoc::[id=mid]", Some("mid"));
        check_id("[#above]\ntoc::[id=mid]", Some("mid"));
        check_id("[id=above]\ntoc::[id=mid]", Some("mid"));
        check_id("[[above]]\ntoc::[]", Some("above"));
        check_id("[#above]\ntoc::[]", Some("above"));
    }

    #[test]
    fn brackets_in_the_macro_are_no_anchor() {
        check_id("toc::[[x]]", None);
        check_id("[#above]\ntoc::[[x]]", Some("above"));
        check_id("toc::[[x,id=y]]", Some("y]"));
    }

    #[test]
    fn macro_title_wins_over_the_ones_above() {
        check_title("toc::[title=T]", Some("T"));
        check_title(".Above\ntoc::[title=T]", Some("T"));
        check_title("[title=A2]\ntoc::[title=T]", Some("T"));
        check_title("[title=A2]\ntoc::[]", Some("A2"));
        check_title(".Above\ntoc::[title=]", Some(""));

        // The title substitutions apply once, however the value is quoted.
        let title = Some("<strong>b</strong> &lt;x&gt;");
        check_title("toc::[title='*b* <x>']", title);
        check_title("toc::[title=\"*b* <x>\"]", title);

        // Only a `.Title` line has a title source.
        let doc = Parser::default().parse(".Above\ntoc::[title=T]");
        let block = doc.child_blocks().next().unwrap();
        assert!(block.title_source().is_none());
    }

    #[test]
    fn a_table_of_contents_has_no_caption() {
        let doc = Parser::default().parse(".T\ntoc::[caption=C]");
        let block = doc.child_blocks().next().unwrap();
        assert!(block.caption().is_none());
        assert!(block.number().is_none());
    }

    #[test]
    fn text_of_a_reference_to_the_macro() {
        for (source, text) in [
            ("toc::[id=x,title=T]", "T"),
            ("[[x,RA]]\ntoc::[]", "RA"),
            ("[[x,RA]]\ntoc::[reftext=RM]", "RM"),
            ("[reftext=RA]\n.T\ntoc::[id=x,reftext=RM]", "RM"),
        ] {
            let source = format!("{source}\n\n<<x>>");
            let doc = Parser::default().parse(&source);
            let block = doc.child_blocks().last().unwrap();
            assert_eq!(
                block.rendered_content(),
                Some(format!("<a href=\"#x\">{text}</a>").as_str()),
                "{source}"
            );
        }
    }

    #[test]
    fn selector_matches_the_macro_role() {
        let doc = Parser::default().parse("[.q]\ntoc::[role=r]");
        let count = |role: &'static str| doc.find_blocks(&BlockSelector::new().role(role)).count();

        assert_eq!(count("r"), 1);
        assert_eq!(count("q"), 0);
    }
}
