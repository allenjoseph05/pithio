use super::*;

fn rows(f: &Frame) -> Vec<(String, String)> {
    f.rows.iter().map(|r| (crate::query::frame::cell_text(&r[0]), crate::query::frame::cell_text(&r[2]))).collect()
}

#[test]
fn yaml_paths_lists_block_scalars_and_documents() {
    let y = "apiVersion: v1\nkind: Pod\nmetadata:\n  name: web  # the name\n  labels:\n    app: \"web app\"\nspec:\n  containers:\n  - name: a\n    image: nginx:1.25\n    ports:\n      - 80\n      - 443\n  - name: b\n    args: [\"--x\", \"--y\"]\n  script: |\n    echo one\n    echo two\n---\nkind: Service\n";
    let f = yaml(y).unwrap();
    let r = rows(&f);
    for want in [
        ("metadata.name", "web"),
        ("metadata.labels.app", "web app"),
        ("spec.containers[0].image", "nginx:1.25"),
        ("spec.containers[0].ports[1]", "443"),
        ("spec.containers[1].name", "b"),
        ("spec.containers[1].args[0]", "--x"),
        ("spec.containers[1].args[1]", "--y"),
        ("spec.script", "echo one\necho two\n"),
        ("kind", "Service"),
    ] {
        assert!(r.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} not in {r:?}");
    }
    assert!(f.columns.iter().any(|c| c.name == "doc"));
}

#[test]
fn what_yaml_reads_only_in_part_is_said() {
    let y = "a: 1\nb: !Ref Other\n? [x, y]\n: z\nc: [unclosed, list\nd: 2\ne: 3\nf: 4\n";
    let f = yaml(y).unwrap();
    let p = f.partial.clone().unwrap_or_default();
    assert!(p.contains("1 values with a tag") && p.contains("explicit keys"), "{p}");
}

#[test]
fn toml_tables_arrays_of_tables_and_multiline_values() {
    let t = "[package]\nname = \"pithio\"\nversion = \"0.2.0\"\n\n[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\n\n[[bin]]\nname = \"a\"\n\n[[bin]]\nname = \"b\"\npath = 'src/b.rs'\n\n[tool.x]\nlist = [\n  1,\n  2,\n]\ndesc = \"\"\"\nline one\nline two\"\"\"\n";
    let f = toml(t).unwrap();
    let r = rows(&f);
    for want in [
        ("package.name", "pithio"),
        ("bin[1].name", "b"),
        ("bin[1].path", "src/b.rs"),
        ("tool.x.desc", "line one\nline two"),
    ] {
        assert!(r.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} not in {r:?}");
    }
    for want in
        [("tool.x.list[1]", "2"), ("dependencies.serde.version", "1"), ("dependencies.serde.features[0]", "derive")]
    {
        assert!(r.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} not in {r:?}");
    }
    assert!(f.partial.is_none(), "{:?}", f.partial);
    let nested = toml(
        "[[s]]
name = \"a\"
[[s.check]]
port = 1
[[s.check]]
port = 2
[[s]]
name = \"b\"
[[s.check]]
port = 3
",
    )
    .unwrap();
    let r = rows(&nested);
    for want in [("s[0].check[1].port", "2"), ("s[1].check[0].port", "3")] {
        assert!(r.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} not in {r:?}");
    }
    assert_eq!(number("0444"), Cell::Null);
    assert_eq!(number("0.5"), Cell::Real(0.5));
}

#[test]
fn xml_paths_with_positions_attributes_and_entities() {
    let x = "<?xml version=\"1.0\"?>\n<project xmlns=\"http://x\">\n  <deps>\n    <dep scope=\"test\"><id>a &amp; b</id></dep>\n    <dep>\n      <id>c</id>\n    </dep>\n  </deps>\n  <!-- c -->\n  <name><![CDATA[x < y]]></name>\n</project>\n";
    let f = xml(x).unwrap();
    let r = rows(&f);
    for want in [
        ("project/@xmlns", "http://x"),
        ("project/deps/dep[1]/@scope", "test"),
        ("project/deps/dep[1]/id", "a & b"),
        ("project/deps/dep[2]/id", "c"),
        ("project/name", "x < y"),
    ] {
        assert!(r.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} not in {r:?}");
    }
}

#[test]
fn makefile_targets_variables_and_recipes() {
    let m = "CC ?= gcc\nCFLAGS = -O2 \\\n  -Wall\n\nall: main.o util.o\n\t$(CC) -o app $^\n\nclean:\n\trm -f *.o\n";
    let f = makefile(m).unwrap();
    let r = rows(&f);
    for want in [
        ("CC", "gcc"),
        ("CFLAGS", "-O2 -Wall"),
        ("all", "main.o util.o"),
        ("all", "$(CC) -o app $^"),
        ("clean", "rm -f *.o"),
    ] {
        assert!(r.contains(&(want.0.to_string(), want.1.to_string())), "{want:?} not in {r:?}");
    }
}
