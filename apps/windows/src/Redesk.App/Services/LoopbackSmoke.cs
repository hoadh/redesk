#if REDESK_DIAGNOSTICS
using System.Globalization;
using System.Text.Json;
using Microsoft.UI.Xaml;
using Redesk.App.ViewModels;
using Redesk.Core.Ffi;

namespace Redesk.App.Services;

/// <summary>
/// Phase-5 end-to-end smoke test (<c>--p05-loopback-smoke=SECONDS --out=file.json</c>, diagnostics
/// builds only). Starts a core on in-memory transports whose loopback connector pushes a moving test
/// pattern, opens a session in a real tab (so the real <c>SessionView</c> prepares and binds its
/// <c>SwapChainPanel</c> on the UI thread), lets frames flow, sends synthetic input through the same
/// view-model calls the view uses, toggles focus, closes the tab and shuts the core down. The numbers
/// (presenter counters, what the loopback probe received) go to the JSON file; the app then exits.
/// </summary>
internal static class LoopbackSmoke
{
    private const string ConnectorToml = "protocol = \"rdp\"\nframes_fps = 30\nwidth = 1280\nheight = 720\n";
    private const int RemoteWidth = 1280;
    private const int RemoteHeight = 720;
    private static readonly JsonSerializerOptions JsonOptions = new() { WriteIndented = true };

    public static async Task RunAsync(MainWindow window, LaunchOptions options)
    {
        var results = new Dictionary<string, object?>
        {
            ["core_version"] = RedeskMethods.CoreVersion(),
            ["machine"] = Environment.MachineName,
            ["os"] = Environment.OSVersion.VersionString,
            ["started_utc"] = DateTime.UtcNow.ToString("O", CultureInfo.InvariantCulture),
        };
        var directory = Path.Combine(Path.GetTempPath(), "redesk-p05-smoke-" + Guid.NewGuid().ToString("N"));
        try
        {
            Directory.CreateDirectory(directory);
            // A smoke on a GPU box measures the hardware path; test cores default to WARP.
            Environment.SetEnvironmentVariable("REDESK_PRESENTER_HARDWARE", "1");
            await RunCoreAsync(window, options.LoopbackSmokeSeconds, directory, results);
        }
#pragma warning disable CA1031 // The smoke test must always write a result file.
        catch (Exception ex)
#pragma warning restore CA1031
        {
            results["error"] = ex.ToString();
        }

        try
        {
            await File.WriteAllTextAsync(
                options.OutputPath ?? Path.Combine(AppContext.BaseDirectory, "p05-loopback-smoke.json"),
                JsonSerializer.Serialize(results, JsonOptions));
            Directory.Delete(directory, recursive: true);
        }
#pragma warning disable CA1031 // Best effort: the temp directory is disposable.
        catch (Exception ex)
#pragma warning restore CA1031
        {
            CoreHost.Log($"smoke cleanup failed: {ex.GetType().Name}");
        }

        Application.Current.Exit();
    }

    private static async Task RunCoreAsync(MainWindow window, int seconds, string directory, Dictionary<string, object?> results)
    {
        if (!await CoreHost.StartTestCoreAsync(AutoAnswerAsync, window.WindowHandle, directory, ConnectorToml))
        {
            throw new InvalidOperationException("test core did not start: " + CoreHost.StartError);
        }

        var core = CoreHost.Core ?? throw new InvalidOperationException("no core");
        var sessions = CoreHost.Sessions ?? throw new InvalidOperationException("no registry");
        var api = core.Sessions();
        var profiles = core.Profiles();
        var profile = await profiles.Save(profiles.NewProfile("p05 smoke", FfiProtocol.Rdp, "loopback.test") with { Username = "smoke" });
        var vm = await sessions.OpenAsync(profile.Id, profile.Name);
        var view = window.AddSessionTab(vm);

        await WaitForAsync(() => vm.Phase == SessionPhase.Connected && vm.IsAttached, TimeSpan.FromSeconds(30), "session connected and view attached");
        results["connected_and_attached"] = true;
        await Task.Delay(1000); // settle: first frames, compositor warm-up

        var presenterBefore = api.PresenterStats(vm.SessionId) ?? throw new InvalidOperationException("no presenter stats");
        var probeBefore = core.TestConnectorCounts(FfiProtocol.Rdp) ?? throw new InvalidOperationException("no probe");
        var clock = System.Diagnostics.Stopwatch.StartNew();

        // Synthetic input through the calls SessionView makes. Pointer positions are view-local DIPs.
        var (w, h) = view.PanelSizeDips();
        results["panel_dips"] = new[] { w, h };
        results["layout"] = window.DescribeLayout();
        var inputResults = new List<FfiInputResult>();
        void Record(FfiInputResult r) => inputResults.Add(r);
        Record(vm.SendPointer((float)(w / 2), (float)(h / 2), PointerButtons.None));
        Record(vm.SendPointer((float)(w / 2), (float)(h / 2), PointerButtons.Left));
        Record(vm.SendPointer((float)(w / 2), (float)(h / 2), PointerButtons.None));
        Record(vm.SendWheel(0, 120));
        Record(vm.SendKey(0x1E, extended: false, down: true)); // A
        Record(vm.SendKey(0x1E, extended: false, down: false));
        Record(vm.SendKey(0x45, extended: true, down: true)); // NumLock as Windows reports it
        Record(vm.SendKey(0x45, extended: true, down: false));
        Record(vm.SendKey(0, extended: false, down: true)); // no scancode: ignored
        Record(vm.SendText("x"));
        var corner = vm.SendPointer(0.5f, 0.5f, PointerButtons.Left); // a press in the letterbox is dropped, a press on the picture is not
        Record(vm.SendPointer(0.5f, 0.5f, PointerButtons.None));
        results["corner_press_result"] = corner.ToString();
        await Task.Delay(200);
        Record(vm.SendPointer((float)(w / 2), (float)(h / 2), PointerButtons.None)); // last pointer = view centre
        vm.NotifyFocusGained();
        await Task.Delay(100);
        vm.NotifyFocusLost();
        results["input_results"] = inputResults.GroupBy(r => r.ToString()).ToDictionary(g => g.Key, g => g.Count());

        var remaining = TimeSpan.FromSeconds(seconds) - clock.Elapsed;
        if (remaining > TimeSpan.Zero)
        {
            await Task.Delay(remaining);
        }

        var presenterAfter = api.PresenterStats(vm.SessionId) ?? throw new InvalidOperationException("presenter vanished");
        var probeAfter = core.TestConnectorCounts(FfiProtocol.Rdp) ?? throw new InvalidOperationException("no probe");
        results["measured_seconds"] = clock.Elapsed.TotalSeconds;
        results["layout_after"] = window.DescribeLayout();
        var presenter = DescribePresenter(presenterBefore, presenterAfter);
        var framesSent = probeAfter.Frames - probeBefore.Frames;
        // Content is 30 fps on a 60 Hz display, so "on time vs vsync" is about 50 % by construction; the
        // meaningful figure here is how many of the produced frames reached the screen.
        presenter["frames_presented_per_frame_sent"] = framesSent > 0 ? (double)(presenterAfter.FramesPresented - presenterBefore.FramesPresented) / framesSent : null;
        results["presenter"] = presenter;
        results["loopback"] = new Dictionary<string, object?>
        {
            ["frames_sent"] = probeAfter.Frames - probeBefore.Frames,
            ["inputs_received"] = probeAfter.Inputs - probeBefore.Inputs,
            ["resizes_total"] = probeAfter.Resizes,
            ["actions_total"] = probeAfter.Actions,
            ["last_pointer_remote_px"] = probeAfter.LastPointer is { } p ? new[] { p.X, p.Y } : null,
            ["expected_pointer_remote_px"] = new[] { RemoteWidth / 2.0, RemoteHeight / 2.0 },
            ["pointer_mapping_ok"] = probeAfter.LastPointer is { } q && Math.Abs(q.X - (RemoteWidth / 2.0)) <= 2 && Math.Abs(q.Y - (RemoteHeight / 2.0)) <= 2,
        };
        results["view_status"] = Describe(presenterAfter.Status);
        results["local_cursor_hidden_while_captured"] = view.LocalCursorHidden;

        vm.Close(); // detaches the view on the UI thread, ends the session
        await Task.Delay(300);
        results["presenter_released_after_close"] = api.PresenterStats(vm.SessionId) is null;
        results["shutdown_clean"] = await CoreHost.ShutdownAsync(TimeSpan.FromSeconds(5));
    }

    private static Dictionary<string, object?> DescribePresenter(FfiPresenterStats before, FfiPresenterStats after)
    {
        var refresh = after.RefreshIntervals - before.RefreshIntervals;
        var missed = after.MissedIntervals - before.MissedIntervals;
        return new Dictionary<string, object?>
        {
            ["adapter"] = after.AdapterName,
            ["size"] = $"{after.Width}x{after.Height}",
            ["frames_presented"] = after.FramesPresented - before.FramesPresented,
            ["updates_accepted"] = after.UpdatesAccepted - before.UpdatesAccepted,
            ["uploads"] = after.Uploads - before.Uploads,
            ["refresh_intervals"] = refresh,
            ["missed_intervals"] = missed,
            ["stats_unavailable"] = after.StatsUnavailable - before.StatsUnavailable,
            ["on_time_ratio_vs_vsync"] = refresh > 0 ? (double)(refresh - Math.Min(missed, refresh)) / refresh : null,
            ["cpu_frame_avg_us"] = after.CpuFrameAvgUs,
            ["cpu_frame_max_us"] = after.CpuFrameMaxUs,
            ["device_recoveries"] = after.DeviceRecoveries,
            ["render_restarts"] = after.RenderRestarts,
            ["attaches"] = after.Attaches,
            ["quiesce_forced"] = after.QuiesceForced,
        };
    }

    private static string Describe(FfiViewStatus status) => status switch
    {
        FfiViewStatus.Failed f => "failed: " + f.Message,
        FfiViewStatus.Running => "running",
        FfiViewStatus.Recovering => "recovering",
        _ => "detached",
    };

    /// <summary>Answers the credentials prompt of the loopback connector; nothing else is expected.</summary>
    private static Task AutoAnswerAsync(PromptViewModel prompt)
    {
        if (prompt is CredentialsPromptViewModel credentials)
        {
            credentials.Username = "smoke";
            credentials.Password = "smoke-password";
            credentials.SubmitCommand.Execute(null);
        }

        return Task.CompletedTask;
    }

    private static async Task WaitForAsync(Func<bool> condition, TimeSpan timeout, string what)
    {
        var deadline = DateTime.UtcNow + timeout;
        while (!condition())
        {
            if (DateTime.UtcNow > deadline)
            {
                throw new TimeoutException("timed out waiting for: " + what);
            }

            await Task.Delay(50);
        }
    }
}
#endif
