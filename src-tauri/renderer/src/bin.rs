fn main() {
    let args: Vec<String> = std::env::args().collect();
    moment_renderer::run(args);
}
