use crate::model::File;
use crate::{read, resolve, write};

fn load(sources: &[(&str, &str)]) -> Vec<File> {
    sources.iter().map(|(p, t)| read(p.to_string(), t.as_bytes().to_vec()).unwrap()).collect()
}

/// Lists links as `file:line → file:name`.
fn links(files: &[File]) -> Vec<String> {
    let mut out = vec![];
    for (f, found) in resolve::resolve(files).iter().enumerate() {
        for l in found {
            out.push(format!("{}:{} → {}:{}", files[f].defs[0].name, l.span.start.0 + 1, files[l.to.0].defs[0].name, files[l.to.0].defs[l.to.1].name));
        }
    }
    out
}

#[track_caller]
fn has(found: &[String], line: &str) {
    assert!(found.iter().any(|l| l == line), "missing: {line}\n{found:#?}");
}

const VIEW: &str = concat!(r##"<%@page import="com.shop.Util"%>
<%-- "##, "\u{C124}\u{BA85}", r##" : Order <div id="old"> --%>
<%@ include file="/WEB-INF/include/head.jsp" %>
<script src="/static/js/ORDER_01.js?t=<%=Stamp.get("ORDER_01.js")%>" defer></script>
<script>var G_USER = '<%= Util.find("x") %>';</script>
<button id="btnNext" onclick="ORDER_01.next();"><span>Next</span></button>
<input id="amount" placeholder="Amount">
"##);
const SCRIPT: &str = r##"var ORDER_LIMIT = 10000000;
var ORDER_01 = {
    data: { step: 1 },
    init: function () { var shared = 1; shared; this.next(); },
    next: function (param) {
        if ($('#amount').val() > ORDER_LIMIT) return;
        ajaxSubmit('ORDER_01_A03', {}, function (data) { ORDER_01.data.step = 2; });
        Router.go('ORDER_02', G_USER);
        shared();
    }
};
"##;

fn shop() -> Vec<File> {
    load(&[
        ("web/view/ORDER_01_V.jsp", VIEW),
        ("web/view/ORDER_02_V.jsp", "<div id=\"amount\"></div>"),
        ("web/WEB-INF/include/head.jsp", "<script src=\"/js/common.js\"></script>"),
        ("static/js/common.js", "function shared() {}\nfunction ajaxSubmit(id) {}"),
        ("static/js/other.js", "function shared() {}"),
        ("static/js/ORDER_01.js", SCRIPT),
        ("web/action/ORDER_01_A03_A.jsp", "<%@page import=\"com.shop.*\"%>\n<%\n  Session s = Manager.open();\n  s.owner().name();\n  int limit = Limits.MAX;\n%>"),
        ("xml/ORDER_01_A03.xml", "<?xml version=\"1.0\"?>\n<jex>\n <class><![CDATA[ORDER_01_A03_A]]></class>\n <name><![CDATA[My orders]]></name></jex>"),
        ("src/com/shop/Util.java", "package com.shop;\npublic class Util { public static String find(String k) { return null; } }"),
        ("src/com/shop/Manager.java", "package com.shop;\npublic class Manager { public static Session open() { return null; } }"),
        ("src/com/shop/Session.java", "package com.shop;\npublic class Session extends Base { }"),
        ("src/com/shop/Base.java", "package com.shop;\npublic class Base { public Owner owner() { return null; } }"),
        ("src/com/shop/Owner.java", "package com.shop;\npublic class Owner { public String name() { return null; } }"),
        ("src/com/shop/Limits.java", "package com.shop;\npublic class Limits { public static final int MAX = 500; }"),
    ])
}

#[test]
fn links_pages_scripts_and_services() {
    let files = shop();
    let found = links(&files);
    has(&found, "ORDER_01_V.jsp:3 → head.jsp:head.jsp");
    has(&found, "ORDER_01_V.jsp:4 → ORDER_01.js:ORDER_01.js");
    has(&found, "ORDER_01_V.jsp:5 → Util.java:find");
    has(&found, "ORDER_01_V.jsp:6 → ORDER_01.js:ORDER_01.next");
    has(&found, "ORDER_01.js:4 → ORDER_01.js:ORDER_01.next");
    has(&found, "ORDER_01.js:6 → ORDER_01_V.jsp:#amount");
    has(&found, "ORDER_01.js:6 → ORDER_01.js:ORDER_LIMIT");
    has(&found, "ORDER_01.js:7 → ORDER_01_A03_A.jsp:ORDER_01_A03_A.jsp");
    has(&found, "ORDER_01.js:7 → ORDER_01.js:ORDER_01.data.step");
    has(&found, "ORDER_01.js:8 → ORDER_02_V.jsp:ORDER_02_V.jsp");
    has(&found, "ORDER_01.js:8 → ORDER_01_V.jsp:G_USER");
    // Of two globals with one name, the one this page loads wins; locals are not globals
    has(&found, "ORDER_01.js:9 → common.js:shared");
    assert!(!found.iter().any(|l| l.contains("other.js") || l == "ORDER_01.js:4 → common.js:shared"));
    has(&found, "ORDER_01_A03.xml:3 → ORDER_01_A03_A.jsp:ORDER_01_A03_A.jsp");
}

#[test]
fn java_follows_types() {
    let found = links(&shop());
    has(&found, "ORDER_01_A03_A.jsp:3 → Manager.java:open");
    has(&found, "ORDER_01_A03_A.jsp:4 → Base.java:owner");
    has(&found, "ORDER_01_A03_A.jsp:4 → Owner.java:name");
    has(&found, "ORDER_01_A03_A.jsp:5 → Limits.java:MAX");
}

#[test]
fn elements_carry_visible_text() {
    let files = shop();
    let doc = |name: &str| files[0].defs.iter().find(|d| d.name == name).map(|d| d.doc.clone());
    assert_eq!(files[0].defs[0].doc, "Order");
    assert_eq!(doc("#btnNext").unwrap(), "<button> Next");
    assert_eq!(doc("#amount").unwrap(), "<input> Amount");
    assert_eq!(doc("#old"), None);
    let limit = files[5].defs.iter().find(|d| d.name == "ORDER_LIMIT").unwrap();
    assert_eq!((limit.doc.as_str(), limit.span.start), ("10000000", (0, 4)));
}

#[test]
fn reads_an_android_app() {
    let files = load(&[
        ("app/src/main/java/a/MainViewModel.kt", "package a\nimport a.b.Repo\nimport a.b.showToast\nclass MainViewModel(private val repo: Repo) : ViewModel() {\n    val state = Ui(1)\n    companion object {\n        const val MAX = 3\n    }\n    fun load(count: Int) {\n        if (count > MAX) return\n        repo.fetch(\"x\").title\n        state.busy\n        showToast(R.string.done)\n    }\n}\ndata class Ui(val busy: Int)"),
        ("app/src/main/java/a/b/Repo.kt", "package a.b\ninterface Repo {\n    fun fetch(id: String): Item\n}\nclass Item(val title: String)\nfun showToast(id: Int) {}"),
        ("app/src/main/java/a/MainActivity.kt", "package a\nclass MainActivity {\n    fun show() { setContentView(R.layout.main); findViewById(R.id.btn) }\n}"),
        ("app/src/main/res/layout/main.xml", "<a.MainView xmlns:android=\"x\">\n<Button android:id=\"@+id/btn\" android:text=\"@string/done\"/></a.MainView>"),
        ("app/src/main/res/values/strings.xml", "<resources>\n<string name=\"done\">Done</string></resources>"),
        ("app/src/main/AndroidManifest.xml", "<manifest><application>\n<activity android:name=\".MainActivity\"/></application></manifest>"),
    ]);
    let found = links(&files);
    has(&found, "MainViewModel.kt:4 → Repo.kt:Repo");
    has(&found, "MainViewModel.kt:10 → MainViewModel.kt:MAX");
    has(&found, "MainViewModel.kt:11 → Repo.kt:fetch");
    has(&found, "MainViewModel.kt:11 → Repo.kt:title");
    has(&found, "MainViewModel.kt:12 → MainViewModel.kt:busy");
    has(&found, "MainViewModel.kt:13 → Repo.kt:showToast");
    has(&found, "MainViewModel.kt:13 → strings.xml:string/done");
    has(&found, "MainActivity.kt:3 → main.xml:main.xml");
    has(&found, "MainActivity.kt:3 → main.xml:id/btn");
    has(&found, "main.xml:2 → strings.xml:string/done");
    has(&found, "AndroidManifest.xml:2 → MainActivity.kt:MainActivity");
}

#[test]
fn survives_broken_sources() {
    for (path, text) in [("a.jsp", "<% if ("), ("b.jsp", "<%--"), ("c.jsp", "<script>var a = '<%= x"), ("d.html", "<div id=\"\u{AC00}\" onclick=\"f("), ("e.xml", "<jex><id>"), ("f.js", "var = {{{"), ("g.kt", "class {"), ("h.jsp", "<%>"), ("i.jsp", "<%=%>")] {
        links(&load(&[(path, text)]));
    }
    // EUC-KR is read too
    let bytes = encoding_rs::EUC_KR.encode("var A_NAME = '\u{C774}\u{CCB4}';").0.into_owned();
    assert_eq!(read("k.js".into(), bytes).unwrap().defs[1].doc, "'\u{C774}\u{CCB4}'");
}

#[test]
fn labels_are_unique() {
    use protobuf::Message;
    let mut files = shop();
    files.extend(load(&[("dup.js", "function a() {}\nfunction a() {}\nvar b = 1; var b = 2;")]));
    let out = std::env::temp_dir().join(format!("scipify-{}.scip", std::process::id()));
    write::write(&files, &resolve::resolve(&files), "test", &out).unwrap();
    let index = scip::types::Index::parse_from_bytes(&std::fs::read(&out).unwrap()).unwrap();
    std::fs::remove_file(&out).unwrap();
    let mut seen = std::collections::HashSet::new();
    for symbol in index.documents.iter().flat_map(|d| &d.symbols) {
        scip::symbol::parse_symbol(&symbol.symbol).unwrap();
        assert!(seen.insert(&symbol.symbol), "duplicate: {}", symbol.symbol);
    }
}

#[test]
fn pairs_pages_opened_by_a_router() {
    let files = load(&[
        ("web/WEB-INF/layout/default.jsp", "<script src=\"/js/page-common.min.js\"></script>"),
        ("web/view/PAY_01_V.jsp", "<input id=\"amount\"><div id=\"list\"></div>"),
        ("web/view/PAY_02_V.jsp", "<input id=\"amount\">"),
        ("static/event.html", "<script src=\"/js/event-common.js\"></script>\n<script>isEmpty();</script>"),
        ("static/js/page-common.js", "function isEmpty() {}\n(function () { window.Native = { call: 1 }; })();"),
        ("static/js/event-common.js", "function isEmpty() {}"),
        (
            "static/js/PAY_01.js",
            "var PAY_01 = { init: function () {\nisEmpty($('#amount'));\nNative.call();\n$('#list').html('<li id=\"rowOne\">One</li>');\n$('#rowOne');\ndocument.getElementById('amount');\n$(`#list`);\nvar t = `<ul>\n  <li id=\"rowTwo\"></li>`; $('#rowTwo');\n} };",
        ),
    ]);
    let found = links(&files);
    has(&found, "PAY_01_V.jsp:1 → PAY_01.js:PAY_01.js");
    has(&found, "PAY_01.js:2 → PAY_01_V.jsp:#amount");
    has(&found, "PAY_01.js:2 → page-common.js:isEmpty");
    has(&found, "PAY_01.js:3 → page-common.js:Native");
    has(&found, "PAY_01.js:5 → PAY_01.js:#rowOne");
    has(&found, "PAY_01.js:6 → PAY_01_V.jsp:#amount");
    has(&found, "PAY_01.js:7 → PAY_01_V.jsp:#list");
    has(&found, "PAY_01.js:9 → PAY_01.js:#rowTwo");
    has(&found, "event.html:2 → event-common.js:isEmpty");
    let two = files[6].defs.iter().find(|d| d.name == "#rowTwo").unwrap();
    assert_eq!(two.span.start, (8, 10));
    assert!(!found.iter().any(|l| l.contains("PAY_02")));
}
