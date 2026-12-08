#![forbid(unsafe_code)]
use std::env;

fn main() {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(|s| s.as_str()).unwrap_or("status") {
        "status" => {
            let st = kdump::kexec_state();
            let ck = kdump::live_crashkernel();
            println!("{}", kdump::verdict(&st, ck.as_ref()));
            println!("loaded={} crash_size={}", st.loaded, st.crash_size_bytes);
            println!(
                "cmdline crashkernel: {}",
                match &ck {
                    Some(kdump::CrashKernel::Size { bytes, offset }) =>
                        format!("{} bytes @ {:?}", bytes, offset),
                    Some(kdump::CrashKernel::Range { .. }) => "range".into(),
                    Some(kdump::CrashKernel::Auto) => "auto".into(),
                    None => "none".into(),
                }
            );
            println!("vmcore={}", kdump::vmcore_present());
        }
        "recommend" => {
            if let Some(ram) = kdump::total_ram() {
                println!(
                    "ram={:.1} GiB recommend crashkernel={}",
                    ram as f64 / (1u64 << 30) as f64,
                    kdump::recommended_size(ram) / (1024 * 1024)
                );
            }
        }
        "tools" => {
            for (t, ok) in kdump::tools() {
                println!("{t}: {}", if ok { "found" } else { "missing" });
            }
        }
        _ => println!("usage: {} [status|recommend|tools]", args[0]),
    }
}
