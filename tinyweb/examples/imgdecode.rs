//! `cargo run --example imgdecode -- image out.bin`
//!
//! Decodes an image with tinyweb's decoder and writes width, height (u32 LE each) then the
//! pixels as RGBA bytes, so a test harness can compare the decoder against a reference.

use std::{env, fs};

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: imgdecode <image> <out.bin>");
        std::process::exit(2);
    }
    let bytes = fs::read(&args[1]).expect("cannot read the image");
    match tinyweb::decode::decode(&bytes) {
        Some(raster) => {
            let mut out = Vec::with_capacity(8 + raster.pixels.len() * 4);
            out.extend_from_slice(&(raster.width as u32).to_le_bytes());
            out.extend_from_slice(&(raster.height as u32).to_le_bytes());
            for pixel in &raster.pixels {
                out.push((pixel >> 16) as u8);
                out.push((pixel >> 8) as u8);
                out.push(*pixel as u8);
                out.push((pixel >> 24) as u8);
            }
            fs::write(&args[2], &out).expect("cannot write the output");
            println!("{}x{}", raster.width, raster.height);
        }
        None => {
            println!("undecodable");
            std::process::exit(1);
        }
    }
}
