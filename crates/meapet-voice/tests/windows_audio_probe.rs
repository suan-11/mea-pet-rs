#![cfg(windows)]

use meapet_audio::{probe_audio_output, AudioOutputStatus};
use meapet_voice::probe_input_devices;

#[test]
fn probes_survive_the_first_wasapi_thread_exiting() {
    // Run in a separate test binary so the first worker owns the first COM apartment
    // used by WASAPI. Do not assume that the machine has any audio endpoints.
    for _ in 0..2 {
        std::thread::spawn(|| {
            let output = probe_audio_output();
            assert_eq!(output.backend, "wasapi");
            match output.status {
                AudioOutputStatus::Ready { device_name } => assert!(!device_name.is_empty()),
                AudioOutputStatus::InitFailed { reason } => assert!(!reason.is_empty()),
                AudioOutputStatus::NoOutputDevice => {}
            }
            let _ = probe_input_devices();
        })
        .join()
        .expect("WASAPI device probes should complete on each thread");
    }
}
