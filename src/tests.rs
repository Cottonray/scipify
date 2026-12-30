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
        ("app/src/main/java/a/TestDialog.java", "package a;\nclass TestDialog {\n    void show() { setContentView(R.layout.test_dialog); findViewById(R.id.memo); }\n}"),
        ("app/src/main/res-test/layout-land/test_dialog.xml", "<LinearLayout xmlns:android=\"x\">\n<EditText android:id=\"@+id/memo\"/></LinearLayout>"),
        ("web/resources/view/test_dialog.xml", "<view>\n<field android:id=\"@+id/memo\"/></view>"),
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
    has(&found, "TestDialog.java:3 → test_dialog.xml:test_dialog.xml");
    has(&found, "TestDialog.java:3 → test_dialog.xml:id/memo");
    let folders = ["app/res/layout/a.xml", "res-test/layout-land/a.xml", "app/resDebug/values/a.xml", "app/res-test/other/a.xml", "src/main/resources/xml/a.xml", "res.xml"].map(resolve::resource_folder);
    assert_eq!(folders, [Some("layout"), Some("layout-land"), Some("values"), None, None, None]);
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

#[test]
fn go_follows_packages_and_receivers() {
    let found = links(&load(&[
        ("go.mod", "module example.com/shop\n\ngo 1.24\n"),
        ("main.go", "package main\n\nimport \"example.com/shop/store\"\n\nfunc main() {\n\ts := store.Open()\n\ts.Save()\n\ts.Log.Print()\n\thelp()\n}\n"),
        ("help.go", "package main\n\nfunc help() {}\n"),
        ("store/store.go", "package store\n\ntype Store struct{ Log *Logger }\n\ntype Logger struct{}\n\nfunc (l *Logger) Print() {}\n\nfunc Open() *Store { return nil }\n\nfunc (s *Store) Save() { s.Log.Print() }\n"),
        ("other/other.go", "package other\n\ntype T struct{}\n\nfunc (t T) Save() {}\n\nfunc help() {}\n"),
    ]));
    has(&found, "main.go:6 → store.go:Open");
    has(&found, "main.go:7 → store.go:Save");
    has(&found, "main.go:8 → store.go:Print");
    has(&found, "main.go:9 → help.go:help");
    has(&found, "store.go:11 → store.go:Print");
    assert!(!found.iter().any(|l| l.starts_with("main.go") && l.contains("→ other.go")), "{found:#?}");
}

#[test]
fn rust_follows_modules_and_impls() {
    let found = links(&load(&[
        ("Cargo.toml", "[package]\nname = \"shop\"\n"),
        ("src/main.rs", "mod store;\nuse crate::store::{Store, open as start};\nfn main() {\n    let s = start();\n    s.save();\n    store::check(&s);\n    println!(\"{}\", store::check(&s));\n    let v: Vec<u8> = vec![];\n    v.len();\n}\n"),
        ("src/store.rs", "pub struct Store { log: Log }\nstruct Log;\nimpl Log { fn print(&self) {} }\nimpl Store {\n    pub fn save(&self) { self.log.print(); }\n    pub fn len(&self) -> usize { 0 }\n}\npub fn open() -> Store { todo!() }\npub fn check(s: &Store) {}\n"),
    ]));
    has(&found, "main.rs:2 → store.rs:Store");
    has(&found, "main.rs:4 → store.rs:open");
    has(&found, "main.rs:5 → store.rs:save");
    has(&found, "main.rs:6 → store.rs:check");
    has(&found, "main.rs:7 → store.rs:check");
    has(&found, "store.rs:5 → store.rs:print");
    assert!(!found.iter().any(|l| l.starts_with("main.rs:9")), "{found:#?}");
}

#[test]
fn c_prefers_definitions_to_prototypes() {
    let found = links(&load(&[
        ("src/main.c", "#include \"list.h\"\nstatic int help(void) { return MAX; }\nint main(void) {\n    struct list *l = list_new();\n    l->size = help();\n    return 0;\n}\n"),
        ("src/list.h", "#define MAX 10\nstruct list { int size; };\nstruct list *list_new(void);\n"),
        ("src/list.c", "#include \"list.h\"\nstatic int help(void) { return 1; }\nstruct list *list_new(void) { help(); return 0; }\n"),
    ]));
    has(&found, "main.c:1 → list.h:list.h");
    has(&found, "main.c:2 → list.h:MAX");
    has(&found, "main.c:4 → list.c:list_new");
    has(&found, "main.c:5 → list.h:size");
    has(&found, "main.c:5 → main.c:help");
    has(&found, "list.c:3 → list.c:help");
}

#[test]
fn cpp_follows_classes() {
    let found = links(&load(&[
        ("shape.hpp", "namespace geo {\nclass Shape {\npublic:\n  double area() const;\n  int id;\n};\nclass Square : public Shape {};\n}\n"),
        ("shape.cpp", "#include \"shape.hpp\"\nnamespace geo {\ndouble Shape::area() const { return id; }\n}\n"),
        ("main.cpp", "#include \"shape.hpp\"\nint main() {\n  geo::Square s;\n  s.area();\n  auto p = new geo::Shape();\n  p->area();\n}\n"),
    ]));
    has(&found, "main.cpp:3 → shape.hpp:Square");
    has(&found, "main.cpp:4 → shape.cpp:area");
    has(&found, "main.cpp:6 → shape.cpp:area");
    has(&found, "shape.cpp:3 → shape.hpp:id");
}

#[test]
fn python_follows_imports_and_self() {
    let found = links(&load(&[
        ("app/main.py", "from .store import Store, open_store as start\nfrom app import util\nimport app.util as u\n\ns = start()\ns.save()\nutil.check(s)\nu.check(s)\n'a'.save()\n"),
        ("app/__init__.py", ""),
        ("app/util.py", "def check(s):\n    pass\n"),
        ("app/store.py", "class Base:\n    def close(self):\n        pass\n\nclass Store(Base):\n    def __init__(self):\n        self.log = Log()\n\n    def save(self):\n        self.log.write()\n        self.close()\n\nclass Log:\n    def write(self):\n        pass\n\ndef open_store() -> Store:\n    return Store()\n"),
    ]));
    has(&found, "main.py:1 → store.py:Store");
    has(&found, "main.py:5 → store.py:open_store");
    has(&found, "main.py:6 → store.py:save");
    has(&found, "main.py:7 → util.py:check");
    has(&found, "main.py:8 → util.py:check");
    has(&found, "store.py:10 → store.py:write");
    has(&found, "store.py:11 → store.py:close");
}

#[test]
fn typescript_follows_imports_and_types() {
    let found = links(&load(&[
        ("src/api/index.ts", "export * from './client';\n"),
        ("src/api/client.ts", "export interface User { name: string }\nexport class Client {\n  constructor(private log: Log) {}\n  user(): User { this.log.write(); return null as any; }\n}\nclass Log { write() {} }\nexport const make = (): Client => new Client(new Log());\n"),
        ("src/page.tsx", "import { make, Client as C } from '@/api';\nimport { helper } from './help.js';\nconst c = make();\nexport function Page() {\n  const u = c.user();\n  helper(u.name);\n  return <Row title={u.name} />;\n}\nfunction Row(p: { title: string }) { return null; }\n"),
        ("src/help.ts", "export function helper(s: string) {}\n"),
        ("src/other.ts", "export function helper(s: string) {}\n"),
    ]));
    has(&found, "page.tsx:3 → client.ts:make");
    has(&found, "page.tsx:5 → client.ts:user");
    has(&found, "page.tsx:6 → help.ts:helper");
    has(&found, "page.tsx:6 → client.ts:name");
    has(&found, "page.tsx:7 → page.tsx:Row");
    has(&found, "client.ts:4 → client.ts:write");
    assert!(!found.iter().any(|l| l.contains("→ other.ts")), "{found:#?}");
}

#[test]
fn csharp_php_ruby_and_swift_follow_types() {
    let found = links(&load(&[
        ("Store.cs", "namespace Shop;\npublic class Store : Base {\n  private readonly Log log = new Log();\n  public void Save() { log.Write(); Close(); }\n}\npublic class Base { protected void Close() {} }\npublic class Log { public void Write() {} }\n"),
        ("Program.cs", "using Shop;\nclass Program {\n  static void Main() {\n    var s = new Store();\n    s.Save();\n  }\n}\n"),
        ("store.php", "<?php\nnamespace Shop;\nclass Store {\n  private Log $log;\n  public static function open(): Store { return new Store(); }\n  public function save() { $this->log->write(); }\n}\nclass Log { public function write() {} }\n"),
        ("index.php", "<?php\nuse Shop\\Store;\n$s = Store::open();\n$s->save();\n"),
        ("store.rb", "class Store\n  def save\n    check\n  end\n  def check; end\nend\n"),
        ("main.rb", "require_relative 'store'\ns = Store.new\ns.save\n"),
        ("Store.swift", "class Store {\n  let log = Log()\n  func save() { log.write() }\n}\nstruct Log { func write() {} }\n"),
        ("main.swift", "let s = Store()\ns.save()\n"),
    ]));
    for line in ["Program.cs:4 → Store.cs:Store", "Program.cs:5 → Store.cs:Save", "Store.cs:4 → Store.cs:Write", "Store.cs:4 → Store.cs:Close"] {
        has(&found, line);
    }
    for line in ["index.php:3 → store.php:open", "index.php:4 → store.php:save", "store.php:6 → store.php:write"] {
        has(&found, line);
    }
    for line in ["main.rb:1 → store.rb:store.rb", "main.rb:2 → store.rb:Store", "main.rb:3 → store.rb:save", "store.rb:3 → store.rb:check"] {
        has(&found, line);
    }
    for line in ["main.swift:1 → Store.swift:Store", "main.swift:2 → Store.swift:save", "Store.swift:3 → Store.swift:write"] {
        has(&found, line);
    }
}

#[test]
fn pages_call_the_app_that_shows_them() {
    let files = load(&[
        ("app/src/main/java/com/shop/Pay.kt", "package com.shop\nclass Pay : Screen() {\n    private val wallet = Wallet()\n    fun open(web: WebView) {\n        web.addJavascriptInterface(Scanner(this), \"Scanner\")\n        web.addJavascriptInterface(wallet, \"Wallet\")\n        web.addJavascriptInterface(make(), \"Keys\")\n    }\n}"),
        ("app/src/main/java/com/shop/Scanner.kt", "package com.shop\nclass Scanner(private val host: Screen) {\n    @JavascriptInterface\n    fun scan(mode: String) {}\n    @JavascriptInterface\n    fun token(): String = \"\"\n    fun hidden() {}\n}"),
        ("app/src/main/java/com/shop/Wallet.java", "package com.shop;\npublic class Wallet {\n    @JavascriptInterface public String balance() { return \"\"; }\n    public void close() {}\n}"),
        ("app/src/main/java/com/shop/Keys.kt", "package com.shop\nclass Keys {\n    @android.webkit.JavascriptInterface\n    fun sign(text: String) = text\n}"),
        ("app/src/main/java/com/shop/Help.java", "package com.shop;\npublic class Help {\n    void open(WebView web) { web.addJavascriptInterface(new Guide(), \"Guide\"); }\n}\nclass Guide { @JavascriptInterface public void close() {} }"),
        ("app/src/main/java/com/shop/Menu.java", "package com.shop;\npublic class Menu {\n    void open(WebView web) {\n        web.addJavascriptInterface(new Object() { @JavascriptInterface public void back() {} }, \"Menu\");\n    }\n}"),
        ("ios/Pay.swift", "class Pay: UIViewController {\n    let handler = Messages()\n    func open(controller: WKUserContentController) {\n        controller.add(self, name: \"Scanner\")\n        controller.add(handler, name: \"Wallet\")\n    }\n}\nextension Pay: WKScriptMessageHandler {\n    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {}\n}"),
        ("ios/Messages.swift", "class Messages: NSObject, WKScriptMessageHandler {\n    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {}\n}"),
        ("web/pay.js", "function pay() {\n    Scanner.scan('qr');\n    window.Scanner.hidden();\n    Wallet.balance();\n    Wallet.close();\n    Keys.sign('x');\n    Guide.close();\n    window.webkit.messageHandlers.Scanner.postMessage({ mode: 'qr' });\n    webkit.messageHandlers.Wallet.postMessage('x');\n    Missing.scan();\n    webkit.messageHandlers.Keys.postMessage('x');\n    Menu.back();\n}"),
        ("web/token.ts", "export function token(): string {\n    return (window as any).Scanner.token();\n}"),
        ("web/page.html", "<button onclick=\"Scanner.scan('bar')\">Scan</button>"),
    ]);
    let found = links(&files);
    // The name leads to where the app gives it, the method to the one that runs
    has(&found, "pay.js:2 → Pay.kt:Scanner");
    has(&found, "pay.js:2 → Scanner.kt:scan");
    has(&found, "pay.js:4 → Pay.kt:Wallet");
    has(&found, "pay.js:4 → Wallet.java:balance");
    has(&found, "pay.js:7 → Help.java:close");
    has(&found, "token.ts:2 → Pay.kt:Scanner");
    has(&found, "token.ts:2 → Scanner.kt:token");
    has(&found, "page.html:1 → Scanner.kt:scan");
    // Whatever make() returns, only one method a page may call is named sign. The same goes for a class without a name
    has(&found, "pay.js:6 → Keys.kt:sign");
    has(&found, "pay.js:12 → Menu.java:back");
    // Only methods marked for pages can be called
    has(&found, "pay.js:3 → Pay.kt:Scanner");
    assert!(!found.iter().any(|l| l.ends_with(":hidden") || l == "pay.js:5 → Wallet.java:close" || l == "pay.js:5 → Help.java:close"));
    // A message handler answers in userContentController
    has(&found, "pay.js:8 → Pay.swift:Scanner");
    has(&found, "pay.js:8 → Pay.swift:userContentController");
    has(&found, "pay.js:9 → Pay.swift:Wallet");
    has(&found, "pay.js:9 → Messages.swift:userContentController");
    // Android names are not message handlers
    assert!(!found.iter().any(|l| l.starts_with("pay.js:10") || l.starts_with("pay.js:11")));
}

#[test]
fn apps_call_the_pages_they_show() {
    let files = load(&[
        (
            "app/src/main/java/com/shop/Result.kt",
            "package com.shop\nclass Result(private val web: WebView) {\n    private val js = \"hidden()\"\n    fun done(code: String) {\n        web.evaluateJavascript(\"onScan('$code')\", null)\n        val js = \"Shop.paid(\" + code + \")\"\n        web.evaluateJavascript(js) { }\n        web.loadUrl(\"javascript:refresh()\")\n        web.evaluateJavascript(\"twice()\", null)\n        web.evaluateJavascript(\"document.title\", null)\n    }\n    fun other(js: String) {\n        web.evaluateJavascript(js, null)\n    }\n}",
        ),
        (
            "app/src/main/java/com/shop/Back.java",
            "package com.shop;\npublic class Back {\n    void back(WebView web, String id) {\n        String js = \"onBack('\" + id + \"')\";\n        web.evaluateJavascript(js, null);\n        web.loadUrl(CLOSE);\n        web.evaluateJavascript(LATER, null);\n    }\n    private static final String CLOSE = \"javascript:window.closeAll()\";\n    private static final String LATER = \"later()\";\n}",
        ),
        (
            "ios/Result.swift",
            "class Result {\n    func done(web: WKWebView, code: String) {\n        web.evaluateJavaScript(\"onScan('\\(code)')\")\n        let js = \"Shop.paid(\" + code + \")\"\n        web.evaluateJavaScript(js, completionHandler: nil)\n        web.evaluateJavaScript(\"twice()\")\n    }\n    func other(web: WKWebView, js: String) {\n        web.evaluateJavaScript(js)\n    }\n}",
        ),
        ("web/scan.js", "function onScan(code) {}\nfunction closeAll() {}\nwindow.closeAll = closeAll;\nfunction twice() {}\nfunction hidden() {}\nfunction later() {}"),
        ("web/shop.js", "var Shop = {\n    paid: function (id) {}\n};\nfunction twice() {}"),
        ("web/app.ts", "export function refresh() {}\n(window as any).refresh = refresh;\nexport function unseen() {}"),
        ("web/page.html", "<script>\nfunction onBack(id) {}\nrefresh();\nunseen();\n</script>"),
    ]);
    let found = links(&files);
    // Android: a script given as it is, kept in a local, and written as an address
    has(&found, "Result.kt:5 \u{2192} scan.js:onScan");
    has(&found, "Result.kt:6 \u{2192} shop.js:Shop.paid");
    has(&found, "Result.kt:8 \u{2192} app.ts:refresh");
    has(&found, "Back.java:4 \u{2192} page.html:onBack");
    has(&found, "Back.java:9 \u{2192} scan.js:closeAll");
    has(&found, "Back.java:10 \u{2192} scan.js:later");
    // iOS
    has(&found, "Result.swift:3 \u{2192} scan.js:onScan");
    has(&found, "Result.swift:4 \u{2192} shop.js:Shop.paid");
    // A name two files have, and a script hidden by a parameter of the same name, are left alone
    assert!(!found.iter().any(|l| l.ends_with(":twice") || l.ends_with(":hidden")), "{found:#?}");
    // What a module puts on window is there for the scripts of the page too, and nothing else of it is
    has(&found, "page.html:3 \u{2192} app.ts:refresh");
    assert!(!found.iter().any(|l| l.ends_with(":unseen")), "{found:#?}");
}

#[test]
fn pages_send_commands_by_name() {
    let files = load(&[
        ("app/src/main/java/com/shop/Actions.kt", "package com.shop\nclass Actions {\n    fun _openCamera_(info: Info?) {}\n    fun _share_(info: Info?) {}\n    fun _twice_(info: Info?) {}\n    fun plain(info: Info?) {}\n}"),
        (
            "app/src/main/java/com/shop/More.java",
            "package com.shop;\npublic class More {\n    void _twice_(Info info) {}\n    void open(Bridge bridge) {\n        bridge.registerHandler(\"pickFile\", new Handler());\n        bridge.registerHandler(NAME, new Handler());\n    }\n}",
        ),
        ("ios/Actions.swift", "class Actions {\n    func open(bridge: Bridge) {\n        bridge.registerHandler(\"share\") { data, done in }\n    }\n    func _openCamera_(info: Info) {}\n}"),
        (
            "web/menu.js",
            "function open(name, kind) {\n    app.callNative('openCamera', { mode: 'qr' }, function (res) {});\n    bridge.callHandler('share', {});\n    bridge.callHandler(\"pickFile\");\n    app.callNative('twice');\n    app.callNative('plain');\n    app.callNative(name);\n    app.callNative('open' + kind);\n    app.other('share');\n}",
        ),
        ("web/menu.ts", "export function share(): void {\n    (window as any).app.callNative('share', {});\n}"),
        ("web/page.html", "<button onclick=\"app.callNative('openCamera', {})\">Scan</button>"),
    ]);
    let found = links(&files);
    // A method the app names after the command, in the Android app and in the iOS app
    has(&found, "menu.js:2 \u{2192} Actions.kt:_openCamera_");
    has(&found, "menu.js:2 \u{2192} Actions.swift:_openCamera_");
    has(&found, "page.html:1 \u{2192} Actions.kt:_openCamera_");
    has(&found, "menu.ts:2 \u{2192} Actions.kt:_share_");
    // A handler registered under the name
    has(&found, "menu.js:3 \u{2192} Actions.swift:share");
    has(&found, "menu.js:4 \u{2192} More.java:pickFile");
    // A name two files answer, a method without the underscores, a name that is not written out, another call
    let lines = |file: &str, from: usize| (from..=9).map(|n| format!("{file}:{n} \u{2192} ")).collect::<Vec<_>>();
    assert!(!found.iter().any(|l| lines("menu.js", 5).iter().any(|start| l.starts_with(start))), "{found:#?}");
}

#[test]
fn a_type_inside_another_needs_its_outer_name() {
    let files = load(&[
        ("app/src/com/app/Cache.java", "package com.app;\npublic class Cache {\n    public static class Entry {}\n    public static class data {}\n}"),
        ("server/src/com/shop/Order.java", "package com.shop;\npublic class Order {}"),
        (
            "server/src/com/shop/Report.java",
            "package com.shop;\nimport java.util.Map;\npublic class Report {\n    void run(Map<String, String> rows) {\n        for (Map.Entry<String, String> row : rows.entrySet()) {}\n        com.vendor.data.Device device = new com.vendor.data.Device();\n        Cache.Entry kept = null;\n        Order order = null;\n        com.app.Cache.Entry same = null;\n    }\n}",
        ),
        ("server/src/com/shop/Rows.java", "package com.shop;\nimport java.util.Map.*;\nclass Rows {\n    Entry<String, String> first;\n}"),
        ("server/src/com/shop/Uses.java", "package com.shop;\nimport com.app.Cache.Entry;\nclass Uses {\n    Entry kept;\n}"),
        ("server/src/com/shop/Stars.java", "package com.shop;\nimport com.app.Cache.*;\nclass Stars {\n    Entry kept;\n}"),
        ("server/src/com/shop/Lines.kt", "package com.shop\nclass Lines {\n    fun run(rows: Map<String, String>) {\n        val first: Map.Entry<String, String>? = null\n        val kept: Cache.Entry? = null\n    }\n}"),
    ]);
    let found = links(&files);
    has(&found, "Report.java:7 \u{2192} Cache.java:Cache");
    has(&found, "Report.java:7 \u{2192} Cache.java:Entry");
    has(&found, "Report.java:8 \u{2192} Order.java:Order");
    has(&found, "Report.java:9 \u{2192} Cache.java:Entry");
    has(&found, "Uses.java:4 \u{2192} Cache.java:Entry");
    has(&found, "Stars.java:4 \u{2192} Cache.java:Entry");
    has(&found, "Lines.kt:5 \u{2192} Cache.java:Entry");
    // The Entry of a library's Map and a part of a package name are not the app's types
    let wrong = ["Report.java:5 ", "Report.java:6 ", "Rows.java:4 ", "Lines.kt:4 "];
    assert!(!found.iter().any(|l| wrong.iter().any(|start| l.starts_with(start)) && (l.ends_with(":Entry") || l.ends_with(":data"))), "{found:#?}");
}

#[test]
fn settings_link_to_code_and_files() {
    let found = links(&load(&[
        ("config/app.yaml", "server:\n  port: &port 8080\n  admin: *port\ninclude: ./extra.json\nscript: scripts/run.sh\n"),
        ("config/extra.json", "{\"limits\": {\"daily\": 5}, \"copy\": {\"$ref\": \"#/limits/daily\"}}"),
        ("scripts/run.sh", "#!/bin/sh\n. ./lib.sh\ngreet hi\n"),
        ("scripts/lib.sh", "greet() { echo \"$1\"; }\n"),
        ("src/App.java", "package a;\npublic class App { String p = get(\"server.port\"); }"),
        ("app.go", "package main\n\nvar p = get(\"server.port\")\n"),
    ]));
    has(&found, "app.yaml:3 → app.yaml:&port");
    has(&found, "app.yaml:4 → extra.json:extra.json");
    has(&found, "app.yaml:5 → run.sh:run.sh");
    has(&found, "extra.json:1 → extra.json:limits.daily");
    has(&found, "run.sh:2 → lib.sh:lib.sh");
    has(&found, "run.sh:3 → lib.sh:greet");
    has(&found, "App.java:2 → app.yaml:server.port");
    has(&found, "app.go:3 → app.yaml:server.port");
}

#[test]
fn languages_do_not_mix() {
    let found = links(&load(&[("a.py", "def run():\n    pass\n"), ("b.go", "package b\n\nfunc main() { run() }\n"), ("c.rb", "run\n"), ("d.js", "run();\n"), ("e.c", "int main(void) { run(); }\n")]));
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn rust_tells_fields_from_methods() {
    let found = links(&load(&[("src/lib.rs", "pub struct Arg { short: u8 }\nimpl Arg {\n    pub fn short(self) -> Self { self }\n}\nimpl From<u8> for Arg {\n    fn from(a: u8) -> Self { todo!() }\n}\nimpl From<u16> for Arg {\n    fn from(a: u16) -> Self { todo!() }\n}\nfn run(a: Arg) {\n    a.short;\n    a.short().short();\n    Arg::from(1);\n}\n")]));
    assert_eq!(found.iter().filter(|l| *l == "lib.rs:12 → lib.rs:short").count(), 1, "{found:#?}");
    assert_eq!(found.iter().filter(|l| *l == "lib.rs:13 → lib.rs:short").count(), 2, "{found:#?}");
    assert!(!found.iter().any(|l| l.ends_with(":from")), "{found:#?}");
}

#[test]
fn secrets_stay_out_of_the_index() {
    let files = load(&[("app.yml", "db:\n  user: shop\n  password: hunter2\n"), ("app.json", "{\"apiKey\": \"abc123\", \"port\": 80}")]);
    let docs: Vec<_> = files.iter().flat_map(|f| &f.defs[1..]).map(|d| (d.name.as_str(), d.doc.as_str())).collect();
    assert_eq!(docs, [("db", ""), ("db.user", "shop"), ("db.password", ""), ("apiKey", ""), ("port", "80")]);
}

const TABLES: &str = "CREATE TABLE shop.orders (\n  order_id NUMBER(10) PRIMARY KEY,\n  buyer_id NUMBER REFERENCES buyers (buyer_id),\n  status VARCHAR2(1) DEFAULT 'N'\n);\nCREATE TABLE buyers (\n  buyer_id NUMBER,\n  name VARCHAR2(30)\n);\nCOMMENT ON COLUMN buyers.name IS 'Buyer''s name';\nALTER TABLE orders ADD (total NUMBER);\nCREATE SEQUENCE order_seq;\nPROMPT don't stop here\n@@pkg/order_pkg.pks\n";
const SPEC: &str = "CREATE OR REPLACE PACKAGE order_pkg IS\n  c_open CONSTANT VARCHAR2(1) := 'N';\n  TYPE t_row IS RECORD (id orders.order_id%TYPE, who buyers%ROWTYPE);\n  TYPE t_rows IS TABLE OF t_row;\n  FUNCTION total(p_id NUMBER) RETURN NUMBER;\n  PROCEDURE close_all;\nEND order_pkg;\n/\n";
const BODY: &str = "CREATE OR REPLACE PACKAGE BODY order_pkg IS
  CURSOR c_all IS SELECT o.order_id, b.name AS who FROM shop.orders o JOIN buyers b ON b.buyer_id = o.buyer_id;
  FUNCTION total(p_id NUMBER) RETURN NUMBER IS
    v_sum NUMBER;
  BEGIN
    SELECT SUM(total) status INTO v_sum FROM orders WHERE order_id = p_id;
    RETURN v_sum;
  END total;
  PROCEDURE close_all IS
    v_rows t_rows;
  BEGIN
    FOR r IN c_all LOOP
      IF total(r.order_id) > 0 THEN
        UPDATE orders SET status = c_open WHERE order_id = r.order_id;
        log_it(r.who);
      END IF;
    END LOOP;
    v_rows(1).who.name := 'x';
    INSERT INTO orders (order_id, buyer_id) VALUES (order_seq.NEXTVAL, 1);
  END;
END order_pkg;
/
CREATE OR REPLACE TRIGGER orders_trg BEFORE UPDATE OF status ON orders FOR EACH ROW
BEGIN
  :new.total := order_pkg.total(:old.order_id);
END;
/
";

#[test]
fn reads_plsql() {
    let files = load(&[
        ("db/tables.sql", TABLES),
        ("db/pkg/order_pkg.pks", SPEC),
        ("db/pkg/order_pkg.pkb", BODY),
        ("db/log_it.prc", "CREATE PROCEDURE log_it(p VARCHAR2) AS\nBEGIN\n  ORDER_PKG.CLOSE_ALL;\n  FOR x IN (SELECT order_id, unknown FROM orders, elsewhere) LOOP NULL; END LOOP;\n  EXIT;\nEND;\n/\n"),
    ]);
    assert_eq!((files[0].language, files[1].language), ("SQL", "PL/SQL"));
    let name = files[0].defs.iter().find(|d| d.name == "name").unwrap();
    assert_eq!(name.doc, "Buyer's name (VARCHAR2(30))");
    let found = links(&files);
    for line in [
        "tables.sql:3 → tables.sql:buyers",
        "tables.sql:3 → tables.sql:buyer_id",
        "tables.sql:14 → order_pkg.pks:order_pkg.pks",
        "order_pkg.pks:3 → tables.sql:order_id",
        "order_pkg.pks:3 → tables.sql:buyers",
        "order_pkg.pks:4 → order_pkg.pks:t_row",
        "order_pkg.pkb:2 → tables.sql:orders",
        "order_pkg.pkb:2 → tables.sql:name",
        "order_pkg.pkb:6 → tables.sql:total",
        "order_pkg.pkb:10 → order_pkg.pks:t_rows",
        "order_pkg.pkb:12 → order_pkg.pkb:c_all",
        "order_pkg.pkb:13 → order_pkg.pkb:total",
        "order_pkg.pkb:13 → tables.sql:order_id",
        "order_pkg.pkb:14 → tables.sql:status",
        "order_pkg.pkb:14 → order_pkg.pks:c_open",
        "order_pkg.pkb:15 → log_it.prc:log_it",
        "order_pkg.pkb:15 → tables.sql:name",
        "order_pkg.pkb:18 → tables.sql:name",
        "order_pkg.pkb:19 → tables.sql:order_seq",
        "order_pkg.pkb:23 → tables.sql:status",
        "order_pkg.pkb:25 → tables.sql:total",
        "order_pkg.pkb:25 → order_pkg.pkb:total",
        "log_it.prc:3 → order_pkg.pks:order_pkg",
        "log_it.prc:3 → order_pkg.pkb:close_all",
        "log_it.prc:4 → tables.sql:order_id",
    ] {
        has(&found, line);
    }
    // The alias `status` is not the column
    assert!(!found.iter().any(|l| l == "order_pkg.pkb:6 → tables.sql:status"));
}

const PROC: &str = "#include <stdio.h>
EXEC SQL INCLUDE order;
EXEC SQL BEGIN DECLARE SECTION;
int g_id;
EXEC SQL END DECLARE SECTION;
void failed(const char *m) { }
int main(void) {
    order_t *o;
    EXEC SQL WHENEVER SQLERROR DO failed(\"it's; over\");
    EXEC SQL DECLARE c1 CURSOR FOR
        SELECT order_id, status FROM orders WHERE name LIKE '%\\' ESCAPE '\\' AND buyer_id = :g_id;
    EXEC SQL OPEN c1;
    if (g_id) EXEC SQL FETCH c1 INTO :o->id, :o->status:g_ind; else failed(\"x\");
    EXEC SQL EXECUTE
      BEGIN order_pkg.close_all; :g_id := order_pkg.total(p_id => 1); END;
    END-EXEC;
    failed(\"done\");
}
";

#[test]
fn reads_proc() {
    let files = load(&[
        ("src/order.pc", PROC),
        ("src/order.h", "typedef struct { int id; char status[2]; } order_t;\n"),
        ("db/tables.sql", TABLES),
        ("db/order_pkg.pkb", BODY),
    ]);
    assert!(files[0].broken.is_empty(), "{:?}", files[0].broken);
    let found = links(&files);
    for line in [
        "order.pc:2 → order.h:order.h",
        "order.pc:9 → order.pc:failed",
        "order.pc:11 → tables.sql:orders",
        "order.pc:11 → tables.sql:status",
        "order.pc:11 → tables.sql:buyer_id",
        "order.pc:11 → order.pc:g_id",
        "order.pc:12 → order.pc:c1",
        "order.pc:13 → order.pc:c1",
        "order.pc:13 → order.h:id",
        "order.pc:13 → order.h:status",
        "order.pc:13 → order.pc:failed",
        "order.pc:15 → order_pkg.pkb:close_all",
        "order.pc:15 → order_pkg.pkb:total",
        "order.pc:15 → order.pc:g_id",
        "order.pc:17 → order.pc:failed",
    ] {
        has(&found, line);
    }
    let old = load(&[(
        "src/old.pc",
        "#include <a.h>\nmain(argc, argv)\nint argc;\nchar **argv;\n{\n    int left;\n    EXEC SQL COMMIT;\n    left = SERVE(0);\n}\nvoid\n#if defined(__STDC__) || defined(__cplusplus)\nSERVE(int *rqst)\n#else\nSERVE(rqst)\nint *rqst;\n#endif\n{\n    char *ptr;\n    main(1, 0);\n}\n",
    )]);
    assert!(old[0].broken.is_empty(), "{:?}", old[0].broken);
    let names: Vec<_> = old[0].defs.iter().map(|d| (d.name.as_str(), d.span.start)).collect();
    assert_eq!(names, [("old.pc", (0, 0)), ("main", (1, 0)), ("SERVE", (11, 0))]);
    has(&links(&old), "old.pc:8 → old.pc:SERVE");
    has(&links(&old), "old.pc:19 → old.pc:main");
    // pkg-config uses the same extension
    assert!(read("zlib.pc".into(), b"prefix=/usr\nName: zlib\nVersion: 1.3\nLibs: -lz\n".to_vec()).is_none());
}

const CHECKOUT: &str = r##"var PAY_01 = {
    onload: function () {
        $('#go').click(function () {
            if (!PAY_01.ready) return;
            PAY_01.verify(function (r) { PAY_01.save(r); });
        });
        $('#later').on('click', function () { ajaxSubmit('PAY_01_A02', {}); });
    },
    verify: function (done) {
        const face = { kind: Step.FACE };
        runSteps({ list: [
            { kind: Step.CARD, skip: () => PAY_01.trusted },
            // { kind: Step.OLD },
        ] }).then(function (r) {
            if (r[Step.FACE] == 'x') { done(r); } else { native.lookAt(function () { done(r); }); }
        }).catch(function () { Step.log(); });
    },
    save: function (r) {
        var id = 'PAY_01_A02';
        switch (r.type) {
            case '01': ajaxSubmit(id, r); break;
            case '11': ajaxSubmit('PAY_01_A02', r, PAY_01.saved); break;
        }
    },
    saved: function () { this.save({}); }
};
"##;

fn flows(path: &str, source: &str, watch: &str) -> Vec<String> {
    let watch = crate::flow::Watch::new(watch).unwrap();
    let mut out = vec![];
    for f in crate::flows(path, source.as_bytes().to_vec(), &watch) {
        assert!(!f.cut);
        for e in &f.events {
            let when: Vec<_> = e.when.iter().map(|w| format!("{}{}", if w.is { "" } else { "not " }, w.test)).collect();
            out.push(format!("{} > {}:{} [{}]", f.entry, e.name, e.line, when.join("; ")));
        }
    }
    out
}

#[test]
fn follows_order_through_callbacks() {
    let found = flows("js/PAY_01.js", CHECKOUT, r"Step\.\w+|native\.lookAt|PAY_01_A02");
    let start = "$('#go').click > ";
    assert_eq!(
        found,
        [
            format!("{start}Step.FACE:10 [not !PAY_01.ready]"),
            format!("{start}Step.CARD:12 [not !PAY_01.ready]"),
            format!("{start}PAY_01_A02:21 [not !PAY_01.ready; r[Step.FACE] == 'x'; r.type === '01']"),
            format!("{start}PAY_01_A02:22 [not !PAY_01.ready; r[Step.FACE] == 'x'; r.type === '11']"),
            format!("{start}native.lookAt:15 [not !PAY_01.ready; not r[Step.FACE] == 'x']"),
            format!("{start}PAY_01_A02:21 [not !PAY_01.ready; not r[Step.FACE] == 'x'; r.type === '01']"),
            format!("{start}PAY_01_A02:22 [not !PAY_01.ready; not r[Step.FACE] == 'x'; r.type === '11']"),
            format!("{start}Step.log:16 [not !PAY_01.ready; catch]"),
            "$('#later').on > PAY_01_A02:7 []".into(),
        ]
    );
}

#[test]
fn follows_scripts_in_pages() {
    let page = "<div>PAY_01_A02</div>\n<script>\nfunction save() { ajaxSubmit('PAY_01_A02'); }\n</script>\n<%-- PAY_01_A02 --%>";
    assert_eq!(flows("web/pay.jsp", page, "PAY_01_A02"), ["save > PAY_01_A02:3 []"]);
    assert_eq!(flows("web/pay.ts", "const go = async (id: string): Promise<void> => { await send('PAY_01_A02'); };", "PAY_01_A02"), ["go > PAY_01_A02:1 []"]);
    let asked = crate::flows("a.js", b"look({ deep: true }).then(f);".to_vec(), &crate::flow::Watch::new("look").unwrap());
    assert_eq!(asked[0].events[0].with, [("deep".to_string(), "true".to_string())]);
    let watch = crate::flow::Watch::new("Step\\.CARD").unwrap();
    let found = crate::flows("a.js", b"run({ kind: Step.CARD, skip: () => \"a\\\\b\" });".to_vec(), &watch);
    let line = crate::flow::line("a.js", &found[0]);
    assert_eq!(line, r#"{"file":"a.js","entry":"","line":1,"cut":false,"events":[{"name":"Step.CARD","line":1,"in":"","when":[],"with":{"skip":"() => \"a\\\\b\""}}]}"#);
}
