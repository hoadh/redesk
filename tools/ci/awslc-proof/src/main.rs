//! Builds and runs aws-lc-rs once (ADR 0005 build proof).
fn main() {
    let d = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, b"redesk");
    println!("sha256 prefix {:02x?}", &d.as_ref()[..4]);
}
