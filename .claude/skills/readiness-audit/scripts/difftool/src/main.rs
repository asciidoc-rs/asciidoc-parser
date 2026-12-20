//! Batch-converts AsciiDoc inputs to embedded HTML with asciidoc-html5 over the
//! local asciidoc-parser. Usage: difftool <manifest> <outdir> [start]
use std::{
    fs,
    io::Write,
    panic,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let manifest = fs::read_to_string(&args[1]).unwrap();
    let outdir = &args[2];
    let start: usize = args.get(3).map(|s| s.parse().unwrap()).unwrap_or(0);
    fs::create_dir_all(outdir).unwrap();

    let current = Arc::new(AtomicUsize::new(usize::MAX));
    let tick = Arc::new(AtomicUsize::new(0));
    {
        // Watchdog: abort when one input runs for more than 20 seconds.
        let current = current.clone();
        let tick = tick.clone();
        std::thread::spawn(move || {
            let mut last = (usize::MAX, 0usize);
            let mut since = Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(250));
                let now = (current.load(Ordering::SeqCst), tick.load(Ordering::SeqCst));
                if now != last {
                    last = now;
                    since = Instant::now();
                } else if now.0 != usize::MAX && since.elapsed() > Duration::from_secs(20) {
                    eprintln!("HANG {}", now.0);
                    std::process::exit(42);
                }
            }
        });
    }

    panic::set_hook(Box::new(|_| {}));
    let mut timing = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(format!("{outdir}/_timing.tsv"))
        .unwrap();

    for (i, path) in manifest.lines().enumerate() {
        if i < start || path.is_empty() {
            continue;
        }
        current.store(i, Ordering::SeqCst);
        tick.fetch_add(1, Ordering::SeqCst);
        let Ok(src) = fs::read_to_string(path) else {
            fs::write(format!("{outdir}/{i}.html"), "UNREADABLE\n").unwrap();
            continue;
        };
        let t = Instant::now();
        let res = panic::catch_unwind(|| {
            let doc = asciidoc_html5::load(&src);
            let warnings: Vec<String> = doc.warnings().map(|w| format!("{w}")).collect();
            (asciidoc_html5::convert_document(&doc), warnings)
        });
        let ms = t.elapsed().as_millis();
        match res {
            Ok((html, warnings)) => {
                fs::write(format!("{outdir}/{i}.html"), html).unwrap();
                fs::write(format!("{outdir}/{i}.warn"), warnings.join("\n")).unwrap();
            }
            Err(e) => {
                let msg = e
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default();
                fs::write(format!("{outdir}/{i}.html"), format!("PANIC: {msg}\n")).unwrap();
            }
        }
        writeln!(timing, "{i}\t{ms}\t{}", src.len()).unwrap();
    }
    current.store(usize::MAX, Ordering::SeqCst);
}
