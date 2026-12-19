use std::process::{Child, Command, Stdio};

use orqis_platform::{
    cpu_name, cpu_temperature, create_child_guard, create_desktop_backend, create_gpu_backend,
    pid_exists, vram_margin_gb, ChildGuard, DesktopAction, DesktopBackend, GpuBackend, GpuReading,
    NullGpu, PlatformError, StubChildGuard, StubDesktopBackend,
};

fn spawn_sleeper() -> Child {
    #[cfg(unix)]
    {
        Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep")
    }
    #[cfg(windows)]
    {
        Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1 >nul"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn ping sleeper")
    }
}

#[test]
fn system_helpers_behave_sensibly() {
    let expected_margin = if cfg!(windows) { 1.6 } else { 0.6 };
    assert!((vram_margin_gb() - expected_margin).abs() < f64::EPSILON);

    assert!(!cpu_name().trim().is_empty());
    let _ = cpu_temperature();

    assert!(pid_exists(std::process::id()));
    assert!(!pid_exists(0));
    assert!(!pid_exists(u32::MAX));
}

#[test]
fn gpu_backend_probe_and_null_gpu_fallback() {
    let null_gpu = NullGpu;
    assert!(null_gpu.info().is_none());
    assert_eq!(null_gpu.read(), GpuReading::default());
    null_gpu.close();

    let gpu0 = create_gpu_backend(0);
    let _ = gpu0.info();
    let _ = gpu0.read();
    gpu0.close();

    // Out-of-range GPU index should gracefully fall back to NullGpu
    let gpu_missing = create_gpu_backend(999);
    assert!(gpu_missing.info().is_none());
    assert_eq!(gpu_missing.read(), GpuReading::default());
    gpu_missing.close();
}

#[test]
fn child_guard_assign_close_and_drop_cleanup() {
    // StubChildGuard contract
    let stub = StubChildGuard;
    stub.assign(12345).unwrap();
    stub.close();

    // Invalid PID 0 rejected
    let guard = create_child_guard(false);
    assert!(guard.assign(0).is_err());

    // Close terminates assigned child
    let mut child1 = spawn_sleeper();
    let pid1 = child1.id();
    assert!(pid_exists(pid1));
    guard.assign(pid1).expect("assign pid1");
    guard.close();
    let _ = child1.wait();
    assert!(!pid_exists(pid1));

    // Drop also terminates assigned child
    let mut child2 = spawn_sleeper();
    let pid2 = child2.id();
    assert!(pid_exists(pid2));
    {
        let guard2 = create_child_guard(true);
        guard2.assign(pid2).expect("assign pid2");
    }
    let _ = child2.wait();
    assert!(!pid_exists(pid2));
}

#[test]
fn desktop_backend_construction_and_invariants() {
    let stub = StubDesktopBackend;
    stub.set_protected_pids(vec![1]);
    assert!(matches!(
        stub.list_apps(),
        Err(PlatformError::Unsupported(_))
    ));
    assert!(matches!(
        stub.launch_app("x"),
        Err(PlatformError::Unsupported(_))
    ));
    assert!(matches!(
        stub.list_windows(),
        Err(PlatformError::Unsupported(_))
    ));
    assert!(matches!(
        stub.focus_window("1"),
        Err(PlatformError::Unsupported(_))
    ));
    assert!(matches!(
        stub.inspect_window("1"),
        Err(PlatformError::Unsupported(_))
    ));
    assert!(matches!(
        stub.validate_control("1", "s1", "e1"),
        Err(PlatformError::Unsupported(_))
    ));
    assert!(matches!(
        stub.perform_action(
            "1",
            DesktopAction::Scroll {
                snapshot_id: "s1".to_string(),
                amount: 3
            }
        ),
        Err(PlatformError::Unsupported(_))
    ));
    stub.clear_snapshots();

    let desktop = create_desktop_backend();
    desktop.set_protected_pids(vec![std::process::id()]);
    desktop.clear_snapshots();

    // list_apps should either succeed or cleanly return Unsupported/PermissionDenied
    match desktop.list_apps() {
        Ok(_) | Err(PlatformError::Unsupported(_)) | Err(PlatformError::PermissionDenied(_)) => {}
        Err(other) => panic!("unexpected list_apps error: {other}"),
    }

    // Invalid window id must fail cleanly with NotFound / Unsupported / PermissionDenied
    let err = desktop
        .inspect_window("not-a-valid-window-id-999999")
        .unwrap_err();
    assert!(
        matches!(
            err,
            PlatformError::NotFound(_)
                | PlatformError::Unsupported(_)
                | PlatformError::PermissionDenied(_)
        ),
        "unexpected error for invalid window_id: {err:?}"
    );
}
