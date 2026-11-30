fn main() {
    let src = std::fs::read_to_string(std::env::args().nth(1).expect("file")).unwrap();
    let program = quickjs::js_parse::parser::parse_script(&src).expect("parse");
    let f = quickjs::js_compile::compiler::compile_script(&program).expect("compile");
    println!("{}", quickjs::js_compile::compiler::disassemble(&f));
}
