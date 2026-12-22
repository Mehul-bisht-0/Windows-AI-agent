//! The 24-pane benchmark gate.
//!
//! [ADR 0001](../../../../../cmux-port/DECISIONS/0001-host-language-and-ui-shell.md) reversal trigger 3,
//! moved forward into sprint 1 by ADR 0002 because measuring it late is the main way this port fails
//! expensively. The thresholds are the ADR's, not invented here:
//!
//! | Metric | Gate |
//! |---|---|
//! | Steady-state private working set | **< 3.0 GB** |
//! | Pane reparent + resize, p95 | **< 100 ms** |
//! | Focused input latency | **< 8.3 ms** (one frame at 120 Hz) |
//!
//! Breaching any of them means the per-pane architecture is wrong and the shared device + shared
//! atlas must land *before* ADR 0001 is reopened.
//!
//! Run: `cargo run --bin cmux-bench [--panes N]`

use std::time::{Duration, Instant};

use cmux_pane::{KeyPress, Pane, key};
use cmux_pty::PtyCommand;
use cmux_render::raster::{Rasteriser, Rgba};
use cmux_render::{DEFAULT_FONT_FAMILY, TextRenderer};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::GetCurrentProcess;

/// ADR 0001 reversal trigger 3.
const MAX_WORKING_SET_BYTES: u64 = 3_000_000_000;
const MAX_RESIZE_P95: Duration = Duration::from_millis(100);
const MAX_INPUT_LATENCY: Duration = Duration::from_micros(8_300);

fn working_set_bytes() -> u64 {
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: querying our own process with a correctly sized struct.
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    };
    if ok.is_ok() {
        counters.WorkingSetSize as u64
    } else {
        0
    }
}

fn percentile(samples: &mut [Duration], p: f64) -> Duration {
    if samples.is_empty() {
        return Duration::ZERO;
    }
    samples.sort_unstable();
    let index = ((samples.len() as f64 - 1.0) * p).round() as usize;
    samples[index]
}

fn main() -> anyhow::Result<()> {
    let pane_count: usize = std::env::args()
        .skip_while(|a| a != "--panes")
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(24);

    println!("cmux 24-pane gate — {pane_count} panes");
    println!("thresholds: working set < 3.0 GB, resize p95 < 100 ms, input < 8.3 ms\n");

    let text = TextRenderer::new(DEFAULT_FONT_FAMILY, 14.0)?;
    let metrics = text.metrics();
    let device = cmux_render::raster::create_test_d3d_device()?;
    let raster = Rasteriser::new(&device)?;

    let baseline = working_set_bytes();
    println!("baseline working set: {:.1} MB", baseline as f64 / 1e6);

    // Each pane gets its own grid and its own render target — deliberately the *expensive* shape, so
    // the gate measures the architecture ADR 0002 warned about rather than an optimised one.
    let (cols, rows) = (80u16, 24u16);
    let (px_w, px_h) = metrics.pixels_for(cols, rows);
    let (px_w, px_h) = (px_w.ceil() as u32, px_h.ceil() as u32);

    let mut panes = Vec::with_capacity(pane_count);
    let mut targets = Vec::with_capacity(pane_count);
    for index in 0..pane_count {
        let mut command = PtyCommand::new("cmd.exe");
        // A pane that produces output then idles — the realistic agent shape.
        command.args(["/c", &format!("echo pane-{index} ready && pause")]);
        panes.push(Pane::spawn(command, cols, rows)?);
        targets.push(raster.create_target(px_w, px_h)?);
    }
    println!("spawned {pane_count} panes at {cols}x{rows} ({px_w}x{px_h} px)");

    // Let every pane reach its prompt.
    let settle = Instant::now() + Duration::from_secs(10);
    while Instant::now() < settle {
        for pane in &mut panes {
            let _ = pane.pump(Duration::from_millis(1));
        }
    }

    // Draw every pane once so render targets are actually populated.
    for (pane, target) in panes.iter().zip(&targets) {
        raster.draw_rows(target, &text, &pane.screen_text(), Rgba::BLACK)?;
    }

    let steady = working_set_bytes();
    println!(
        "steady working set:   {:.1} MB  ({:.1} MB/pane over baseline)",
        steady as f64 / 1e6,
        (steady.saturating_sub(baseline)) as f64 / 1e6 / pane_count as f64
    );

    // Resize every pane, timing each — the reparent+resize path from ADR 0001.
    let mut resize_samples = Vec::with_capacity(pane_count * 2);
    for (index, pane) in panes.iter_mut().enumerate() {
        for (c, r) in [(100u16, 30u16), (cols, rows)] {
            let start = Instant::now();
            pane.resize(c, r)?;
            let (w, h) = metrics.pixels_for(c, r);
            let target = raster.create_target(w.ceil() as u32, h.ceil() as u32)?;
            raster.draw_rows(&target, &text, &pane.screen_text(), Rgba::BLACK)?;
            resize_samples.push(start.elapsed());
            if index == 0 {
                targets[0] = target;
            }
        }
    }
    let resize_p95 = percentile(&mut resize_samples, 0.95);
    println!("resize+redraw p95:    {:.1} ms", resize_p95.as_secs_f64() * 1e3);

    // Input latency on the focused pane: encode a key and hand it to the PTY.
    let mut input_samples = Vec::with_capacity(64);
    if let Some(focused) = panes.first_mut() {
        for _ in 0..64 {
            let start = Instant::now();
            focused.send_key(&KeyPress::key(key::ARROW_UP))?;
            input_samples.push(start.elapsed());
        }
    }
    let input_p95 = percentile(&mut input_samples, 0.95);
    println!("input encode+send p95: {:.2} ms", input_p95.as_secs_f64() * 1e3);

    println!();
    let mut failed = false;
    let mut gate = |name: &str, ok: bool, detail: String| {
        println!("{} {name}: {detail}", if ok { "PASS" } else { "FAIL" });
        failed |= !ok;
    };
    gate(
        "working set",
        steady < MAX_WORKING_SET_BYTES,
        format!("{:.2} GB / 3.00 GB", steady as f64 / 1e9),
    );
    gate(
        "resize p95",
        resize_p95 < MAX_RESIZE_P95,
        format!("{:.1} ms / 100 ms", resize_p95.as_secs_f64() * 1e3),
    );
    gate(
        "input p95",
        input_p95 < MAX_INPUT_LATENCY,
        format!("{:.2} ms / 8.3 ms", input_p95.as_secs_f64() * 1e3),
    );

    for pane in &mut panes {
        let _ = pane.kill();
    }

    if failed {
        println!("\nGATE FAILED — see ADR 0001 reversal trigger 3 before building further on this architecture.");
        std::process::exit(1);
    }
    println!("\nGate passed.");
    Ok(())
}
