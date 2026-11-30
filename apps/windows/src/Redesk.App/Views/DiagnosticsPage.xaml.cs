using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Redesk.App.Interop;
using Redesk.App.Services;
using Redesk.Core.Ffi;
using Redesk.Core.Interop;

namespace Redesk.App.Views;

/// <summary>
/// Hidden diagnostics page (<c>--diagnostics</c>): Rust test-pattern presenter on a
/// SwapChainPanel, stats overlay, event-storm probe, and the unattended G1 self-tests.
/// </summary>
[System.Diagnostics.CodeAnalysis.SuppressMessage("Design", "CA1001", Justification = "XAML pages are not disposed; Unloaded -> Shutdown() detaches and disposes the presenter and storm on the UI thread.")]
public sealed partial class DiagnosticsPage : Page
{
    private const uint StormRate = 10_000;
    private static readonly JsonSerializerOptions JsonOptions = new() { WriteIndented = true };

    private readonly DispatcherQueueTimer _timer;
    private TestPatternPresenter? _presenter;
    private StormRun? _storm;

    public DiagnosticsPage()
    {
        InitializeComponent();
        _timer = DispatcherQueue.CreateTimer();
        _timer.Interval = TimeSpan.FromMilliseconds(500);
        _timer.Tick += (_, _) => UpdateOverlay();
        Panel.SizeChanged += (_, _) => AttachOrResize();
        Panel.CompositionScaleChanged += (_, _) => AttachOrResize();
        Unloaded += (_, _) => Shutdown();
        _ = Task.Run(() =>
        {
            try
            {
                CoreHost.Log($"d3d device ready: {RedeskMethods.DiagPrewarmDevice()}");
            }
            catch (DiagException ex)
            {
                CoreHost.Log($"d3d prewarm failed: {ex.Message}");
            }
        });
    }

    /// <summary>Set by MainWindow; needed to minimize / go full screen in self-tests.</summary>
    internal AppWindow? HostWindow { get; set; }

    private (uint W, uint H, float Sx, float Sy) PanelSize()
    {
        var sx = Panel.CompositionScaleX;
        var sy = Panel.CompositionScaleY;
        return ((uint)Math.Max(1, Math.Round(Panel.ActualWidth * sx)), (uint)Math.Max(1, Math.Round(Panel.ActualHeight * sy)), sx, sy);
    }

    private void AttachOrResize()
    {
        if (Panel.ActualWidth < 1 || Panel.ActualHeight < 1)
        {
            return;
        }

        var (w, h, sx, sy) = PanelSize();
        try
        {
            if (_presenter is null)
            {
                _presenter = TestPatternPresenter.Attach(SwapChainPanelInterop.GetPanelPointer(Panel), w, h, sx, sy);
                _timer.Start();
            }
            else
            {
                _presenter.Resize(w, h, sx, sy);
            }
        }
        catch (DiagException ex)
        {
            CoreHost.Log($"presenter: {ex.Message}");
            StatsText.Text = $"presenter error: {ex.Message}";
        }
    }

    private void Shutdown()
    {
        _timer.Stop();
        _storm?.Dispose();
        _storm = null;
        if (_presenter is not null)
        {
            try
            {
                _presenter.Detach(); // UI thread
            }
            catch (DiagException ex)
            {
                CoreHost.Log($"detach: {ex.Message}");
            }

            _presenter.Dispose();
            _presenter = null;
        }
    }

    private void UpdateOverlay()
    {
        var p = _presenter?.Stats();
        var lines = new List<string>
        {
            $"core {RedeskMethods.CoreVersion()}  adapter {p?.AdapterName}",
            $"present {p?.Width}x{p?.Height} state={p?.State} frames={p?.FramesRendered}",
            $"on-time {(p?.OnTimeRatio is double r ? r.ToString("P2", CultureInfo.InvariantCulture) : "n/a")} missed={p?.MissedIntervals}/{p?.RefreshIntervals} cpu avg/max {p?.CpuFrameAvgUs}/{p?.CpuFrameMaxUs} us",
        };
        if (_storm is not null)
        {
            lines.Add(_storm.Describe());
        }

        StatsText.Text = string.Join(Environment.NewLine, lines);
    }

    private void OnStormClick(object sender, RoutedEventArgs e) => StartStorm(60);

    private StormRun StartStorm(int seconds)
    {
        _storm?.Dispose();
        _storm = null;
        _storm = new StormRun(seconds);
        _timer.Start();
        return _storm;
    }

    /// <summary>Runs the requested G1 self-test, writes JSON results, then exits the app.</summary>
    internal async Task RunSelfTestAsync(LaunchOptions options)
    {
        var results = new Dictionary<string, object?>
        {
            ["core_version"] = RedeskMethods.CoreVersion(),
            ["machine"] = Environment.MachineName,
            ["os"] = Environment.OSVersion.VersionString,
            ["started_utc"] = DateTime.UtcNow.ToString("O", CultureInfo.InvariantCulture),
        };
        try
        {
            if (options.StormSeconds > 0)
            {
                results["storm"] = await RunStormSelfTestAsync(options.StormSeconds);
            }

            if (options.PresentSeconds > 0)
            {
                results["present"] = await RunPresentSelfTestAsync(options.PresentSeconds);
            }
        }
#pragma warning disable CA1031 // Self-test must always write a result file.
        catch (Exception ex)
#pragma warning restore CA1031
        {
            results["error"] = ex.ToString();
        }

        var json = JsonSerializer.Serialize(results, JsonOptions);
        await File.WriteAllTextAsync(options.OutputPath ?? Path.Combine(AppContext.BaseDirectory, "g1-results.json"), json);
        Shutdown();
        Application.Current.Exit();
    }

    private async Task<Dictionary<string, object?>> RunStormSelfTestAsync(int seconds)
    {
        if (HostWindow?.Presenter is OverlappedPresenter overlapped)
        {
            overlapped.Minimize(); // the whole run happens minimized (RT#8)
        }

        await Task.Delay(1000);
        var run = StartStorm(seconds);
        var minimizedAtStart = HostWindow?.Presenter is OverlappedPresenter { State: OverlappedPresenterState.Minimized };
        await Task.Delay(TimeSpan.FromSeconds(Math.Min(5, seconds / 4.0)));
        run.MarkBaseline(); // steady-state baseline after JIT / pool warm-up
        var deadline = DateTime.UtcNow.AddSeconds(seconds + 30);
        while (!run.IsComplete && DateTime.UtcNow < deadline)
        {
            await Task.Delay(250);
        }

        var minimizedAtEnd = HostWindow?.Presenter is OverlappedPresenter { State: OverlappedPresenterState.Minimized };
        var result = run.ToResult();
        result["minimized_at_start"] = minimizedAtStart;
        result["minimized_at_end"] = minimizedAtEnd;
        if (HostWindow?.Presenter is OverlappedPresenter o)
        {
            o.Restore();
        }

        return result;
    }

    private async Task<Dictionary<string, object?>> RunPresentSelfTestAsync(int seconds)
    {
        HostWindow?.SetPresenter(AppWindowPresenterKind.FullScreen);
        await Task.Delay(3000); // settle: attach, resize, DWM composition
        var start = _presenter?.Stats() ?? throw new InvalidOperationException("presenter not attached");
        var sw = Stopwatch.StartNew();
        await Task.Delay(TimeSpan.FromSeconds(seconds));
        var end = _presenter.Stats();
        var refreshes = end.RefreshIntervals - start.RefreshIntervals;
        var missed = end.MissedIntervals - start.MissedIntervals;
        return new Dictionary<string, object?>
        {
            ["seconds"] = sw.Elapsed.TotalSeconds,
            ["width"] = end.Width,
            ["height"] = end.Height,
            ["adapter"] = end.AdapterName,
            ["frames"] = end.FramesRendered - start.FramesRendered,
            ["refresh_intervals"] = refreshes,
            ["missed_intervals"] = missed,
            ["stats_unavailable"] = end.StatsUnavailable - start.StatsUnavailable,
            ["on_time_ratio"] = refreshes > 0 ? (double)(refreshes - Math.Min(missed, refreshes)) / refreshes : null,
            ["cpu_frame_avg_us"] = end.CpuFrameAvgUs,
            ["cpu_frame_max_us"] = end.CpuFrameMaxUs,
            ["state"] = end.State,
            ["last_error"] = end.LastError,
        };
    }

    /// <summary>One storm: Rust emits on its delivery thread, the pump drains on the UI thread.</summary>
    private sealed class StormRun : IDisposable
    {
        private readonly int _seconds;
        private readonly EventPump<DiagEvent> _pump;
        private readonly StormHandle _handle;
        private readonly long _privateBytesBefore;
        private readonly long _managedBefore;
        private ulong _next;
        private long _gaps;
        private long _privateBytesBaseline;
        private long _managedBaseline;

        public StormRun(int seconds)
        {
            _seconds = seconds;
            GC.Collect();
            _managedBefore = GC.GetTotalMemory(forceFullCollection: true);
            _privateBytesBefore = Process.GetCurrentProcess().PrivateMemorySize64;
            _pump = CoreHost.CreateUiPump<DiagEvent>(OnUiEvent, "diag-storm");
            _handle = RedeskMethods.DiagStartStorm(new PumpListener(_pump), StormRate, (uint)(seconds * 1000));
        }

        public bool IsComplete
        {
            get
            {
                var s = _handle.Stats();
                return s.Done && _pump.Handled >= (long)s.Emitted;
            }
        }

        public void Dispose()
        {
            _handle.Dispose(); // Rust StormHandle::drop cancels the storm
            _pump.Complete();
        }

        public void MarkBaseline()
        {
            _managedBaseline = GC.GetTotalMemory(forceFullCollection: true);
            _privateBytesBaseline = Process.GetCurrentProcess().PrivateMemorySize64;
        }

        public string Describe()
        {
            var s = _handle.Stats();
            return $"storm emitted={s.Emitted} delivered={s.Delivered} ui={_pump.Handled} gaps={_gaps} errors={s.ListenerErrors} max-emit={s.MaxEmitNs / 1000} us done={s.Done}";
        }

        public Dictionary<string, object?> ToResult()
        {
            var s = _handle.Stats();
            var managedAfter = GC.GetTotalMemory(forceFullCollection: true);
            var privateAfter = Process.GetCurrentProcess().PrivateMemorySize64;
            return new Dictionary<string, object?>
            {
                ["seconds"] = _seconds,
                ["rate_per_sec"] = StormRate,
                ["emitted"] = s.Emitted,
                ["delivered_rust"] = s.Delivered,
                ["handled_ui"] = _pump.Handled,
                ["seq_gaps"] = _gaps,
                ["listener_errors"] = s.ListenerErrors,
                ["delivery_panics"] = s.DeliveryPanics,
                ["max_emit_us"] = s.MaxEmitNs / 1000.0,
                ["managed_growth_bytes"] = managedAfter - _managedBefore,
                ["private_bytes_growth"] = privateAfter - _privateBytesBefore,
                ["managed_growth_after_warmup_bytes"] = _managedBaseline == 0 ? null : managedAfter - _managedBaseline,
                ["private_bytes_growth_after_warmup"] = _privateBytesBaseline == 0 ? null : privateAfter - _privateBytesBaseline,
                ["complete"] = IsComplete,
            };
        }

        private void OnUiEvent(DiagEvent e)
        {
            if (e.Seq != _next)
            {
                _gaps++;
            }

            _next = e.Seq + 1;
        }
    }

    /// <summary>Runs on the Rust delivery thread: only enqueue, never touch XAML, never throw.</summary>
    private sealed class PumpListener(EventPump<DiagEvent> pump) : DiagnosticsListener
    {
        public void OnEvent(DiagEvent @event)
        {
            try
            {
                pump.Post(@event);
            }
#pragma warning disable CA1031 // An exception must never escape into Rust (RT#7).
            catch (Exception ex)
#pragma warning restore CA1031
            {
                CoreHost.Log($"diag listener: {ex.Message}");
            }
        }
    }
}
