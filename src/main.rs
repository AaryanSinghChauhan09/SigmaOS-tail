#![forbid(unsafe_code)]

fn main() {
    let argv: Vec<Vec<u8>> = std::env::args_os()
        .map(|a| a.as_encoded_bytes().to_vec())
        .collect();
    let code = sigmaos_tail::tail_run(&argv);
    std::process::exit(code);
}
