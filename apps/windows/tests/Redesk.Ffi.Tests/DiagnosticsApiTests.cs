using System.Collections.Concurrent;
using Redesk.Core.Ffi;
using Redesk.Core.Interop;
using Xunit;

namespace Redesk.Ffi.Tests;

/// <summary>Runs in every build: the shipped dll must match the bindings.</summary>
public class NativeLibraryGuardTests
{
    [Fact]
    public void Native_dll_matches_embedded_hash_before_any_call()
    {
        Assert.Equal(NativeLibraryStatus.Ok, NativeLibraryGuard.Verify());
        Assert.Equal(NativeLibraryStatus.HashMismatch,
            NativeLibraryGuard.Verify(Path.Combine(AppContext.BaseDirectory, NativeLibraryGuard.DllName), new string('0', 64)));
        Assert.Equal(NativeLibraryStatus.Missing, NativeLibraryGuard.Verify(Path.GetTempPath()));
        Assert.Matches(@"^\d+\.\d+\.\d+", RedeskMethods.CoreVersion());
    }
}

#if REDESK_DIAGNOSTICS
/// <summary>Gate G1 criteria 1-4 and the storm part of 5, against the real native dll.</summary>
public class DiagnosticsApiTests
{
    [Fact]
    public void Diagnostics_build_is_flagged() => Assert.True(NativeLibraryGuard.DiagnosticsBuild);

    [Fact]
    public void Sync_calls_round_trip()
    {
        Assert.Matches(@"^\d+\.\d+\.\d+", RedeskMethods.CoreVersion());
        Assert.Equal("héllo ✓", RedeskMethods.DiagEcho("héllo ✓"));
    }

    [Fact]
    public async Task Async_call_completes_as_task()
    {
        Assert.Equal("later", await RedeskMethods.DiagEchoAsync("later", 20));
    }

    [Fact]
    public async Task Abandoned_async_call_does_not_crash()
    {
        using var cts = new CancellationTokenSource(TimeSpan.FromMilliseconds(20));
        var slow = RedeskMethods.DiagEchoAsync("slow", 500);
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => slow.WaitAsync(cts.Token));
        // The Rust future still completes and is freed; the process keeps working.
        Assert.Equal("slow", await slow);
        Assert.Equal("after", await RedeskMethods.DiagEchoAsync("after", 1));
    }

    [Fact]
    public void Rust_panic_becomes_exception_and_app_continues()
    {
        var ex = Assert.Throws<PanicException>(() => RedeskMethods.DiagPanic("probe"));
        Assert.Contains("probe", ex.Message);
        Assert.Equal("still alive", RedeskMethods.DiagEcho("still alive"));
    }

    [Fact]
    public void Throwing_listener_is_contained_and_next_events_arrive()
    {
        var listener = new RecordingListener(throwEvery: 100);
        var storm = RedeskMethods.DiagStartStorm(listener, eventsPerSec: 2_000, durationMs: 500);
        var stats = WaitForDrain(storm, TimeSpan.FromSeconds(10));

        Assert.True(stats.Emitted >= 900, $"emitted {stats.Emitted}");
        Assert.Equal(stats.Emitted, stats.Delivered + stats.ListenerErrors);
        Assert.Equal((ulong)listener.Thrown, stats.ListenerErrors);
        Assert.Equal(0ul, stats.DeliveryPanics);
        Assert.True(listener.Thrown > 0);
        listener.AssertGapFree((long)stats.Emitted);
    }

    [Fact]
    public void Storm_10k_per_second_loses_nothing_and_never_blocks_rust()
    {
        // CI-sized (5 s). The full 60 s minimized run is the app's --g1-storm self-test.
        var listener = new RecordingListener(throwEvery: 0);
        var pump = new EventPump<DiagEvent>(
            schedule: work => ThreadPool.UnsafeQueueUserWorkItem(_ => work(), null),
            handler: listener.Consume,
            onError: _ => { });
        listener.Forward = e => pump.Post(e);

        GC.Collect();
        var before = GC.GetTotalMemory(forceFullCollection: true);
        var storm = RedeskMethods.DiagStartStorm(listener, eventsPerSec: 10_000, durationMs: 5_000);
        var stats = WaitForDrain(storm, TimeSpan.FromSeconds(30));
        SpinWait.SpinUntil(() => pump.Handled == (long)stats.Emitted, TimeSpan.FromSeconds(10));
        var growth = GC.GetTotalMemory(forceFullCollection: true) - before;

        Assert.True(stats.Emitted >= 49_000, $"emitted {stats.Emitted}");
        Assert.Equal(stats.Emitted, stats.Delivered);
        Assert.Equal((long)stats.Emitted, pump.Handled);
        listener.AssertConsumedGapFree((long)stats.Emitted);
        // Emit is a channel push and never waits on C#; blocking on the listener would stall it for
        // seconds. The single worst sample also includes OS preemption on shared CI runners (6 ms
        // seen on windows-latest), so the bound is 50 ms, not a tight latency target.
        Assert.True(stats.MaxEmitNs < 50_000_000, $"Rust emit blocked {stats.MaxEmitNs} ns");
        Assert.True(growth < 5 * 1024 * 1024, $"managed growth {growth} bytes");
    }

    [Fact]
    public void Warp_presenter_renders_offscreen_through_ffi()
    {
        using var presenter = TestPatternPresenter.OffscreenWarp(640, 360);
        SpinWait.SpinUntil(() => presenter.Stats().FramesRendered >= 20, TimeSpan.FromSeconds(20));
        presenter.Resize(320, 180, 1.0f, 1.0f);
        presenter.Detach();
        var s = presenter.Stats();
        Assert.Equal("stopped", s.State);
        Assert.True(s.FramesRendered >= 20, $"{s}");
        Assert.Null(s.LastError);
        Assert.Throws<DiagException.Failed>(() => TestPatternPresenter.Attach(0, 10, 10, 1, 1));
    }

    private static StormStats WaitForDrain(StormHandle storm, TimeSpan timeout)
    {
        var deadline = DateTime.UtcNow + timeout;
        StormStats s;
        do
        {
            Thread.Sleep(20);
            s = storm.Stats();
        }
        while ((!s.Done || s.Delivered + s.ListenerErrors + s.DeliveryPanics < s.Emitted) && DateTime.UtcNow < deadline);
        Assert.True(s.Done, "storm did not finish");
        return s;
    }

    /// <summary>Records seqs on the Rust delivery thread; optionally throws or forwards to a pump.</summary>
    private sealed class RecordingListener(int throwEvery) : DiagnosticsListener
    {
        private readonly ConcurrentQueue<ulong> _received = new();
        private readonly ConcurrentQueue<ulong> _consumed = new();

        public int Thrown;

        public Action<DiagEvent>? Forward { get; set; }

        public void OnEvent(DiagEvent @event)
        {
            if (throwEvery > 0 && @event.Seq % (ulong)throwEvery == 0)
            {
                Interlocked.Increment(ref Thrown);
                throw new InvalidOperationException($"listener probe throw at {@event.Seq}");
            }

            _received.Enqueue(@event.Seq);
            Forward?.Invoke(@event);
        }

        public void Consume(DiagEvent e) => _consumed.Enqueue(e.Seq);

        public void AssertGapFree(long emitted)
        {
            var got = _received.ToArray();
            var expected = Enumerable.Range(0, (int)emitted).Select(i => (ulong)i)
                .Where(seq => throwEvery == 0 || seq % (ulong)throwEvery != 0).ToArray();
            Assert.Equal(expected, got);
        }

        public void AssertConsumedGapFree(long emitted) =>
            Assert.Equal(Enumerable.Range(0, (int)emitted).Select(i => (ulong)i), _consumed.ToArray());
    }
}
#endif
