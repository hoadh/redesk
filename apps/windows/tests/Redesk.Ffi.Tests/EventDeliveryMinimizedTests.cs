#if REDESK_DIAGNOSTICS
using System.Diagnostics;
using Redesk.Core.Ffi;
using Xunit;

namespace Redesk.Ffi.Tests;

/// <summary>
/// RT#8: a UI thread that stops draining events (window minimized, screen locked, debugger) must not
/// stall sessions, and no critical event may be lost. The listener below blocks the Rust delivery
/// thread, the harshest form of a busy UI. The 10-minute / 10k events/s minimized storm is a manual
/// run (see docs/reference/ffi-api.md, "Opt-in self-tests"), not a CI test.
/// </summary>
public class EventDeliveryMinimizedTests
{
    private static readonly TimeSpan Stall = TimeSpan.FromSeconds(3);

    [Fact]
    public async Task Sessions_keep_running_while_the_listener_is_blocked_and_every_critical_event_arrives_after_unblock()
    {
        using var dir = new TempDir();
        await using var rig = await CoreTestRig.StartAsync(dir, "protocol = \"rdp\"\n");
        var sessions = rig.Core.Sessions();
        var profile = await rig.AddProfileAsync("minimized.example.com");

        // Warm-up (listener not blocked): save the password so later sessions need no prompt.
        var warm = await sessions.Open(profile);
        var raised = await rig.WaitPrompt(warm);
        rig.Core.Prompts().RespondCredentials(warm, raised.PromptId, "alice", "pw", null, true);
        await rig.WaitState<FfiSessionState.Connected>(warm);
        sessions.Close(warm);
        await rig.WaitFor(e => e is FfiEvent.Cancelled c && c.Session == warm ? c : null);

        // The "UI thread" stops draining.
        using var gate = new ManualResetEventSlim(initialState: false);
        rig.Gate = gate;
        var before = rig.Core.EventStats();

        var longLived = await sessions.Open(profile);
        var opened = new List<ulong> { longLived };
        Assert.True(SpinWait.SpinUntil(() => IsConnected(sessions, longLived), Stall), "session did not connect while the listener was blocked");

        // Heavy session traffic and churn while nothing is consumed.
        var worst = TimeSpan.Zero;
        for (var i = 0; i < 20_000; i++)
        {
            var t = Stopwatch.GetTimestamp();
            sessions.SendInput(longLived, new FfiInputEvent.Pointer(i % 1000, i % 700, 0));
            var took = Stopwatch.GetElapsedTime(t);
            worst = took > worst ? took : worst;
        }

        for (var i = 0; i < 10; i++)
        {
            var id = await sessions.Open(profile);
            opened.Add(id);
            Assert.True(SpinWait.SpinUntil(() => IsConnected(sessions, id), Stall));
            sessions.Close(id);
        }

        // Nothing was handed to the listener, yet Rust kept queueing and the session is alive.
        await Task.Delay(Stall, TestContext.Current.CancellationToken);
        var during = rig.Core.EventStats();
        Assert.True(during.Enqueued > before.Enqueued, "no events were queued while blocked");
        Assert.True(during.Delivered <= before.Delivered + 1, "events were delivered although the listener was blocked");
        Assert.True(IsConnected(sessions, longLived), "the long-lived session died while the listener was blocked");
        Assert.True(worst < TimeSpan.FromMilliseconds(50), $"SendInput blocked for {worst.TotalMilliseconds:F1} ms");

        // The UI thread is back.
        rig.Gate = null;
        gate.Set();
        sessions.Close(longLived);

        // Events of different sessions interleave, so poll the full log instead of consuming it.
        foreach (var id in opened)
        {
            var sid = id;
            Assert.True(
                SpinWait.SpinUntil(
                    () => rig.AllEvents.Any(e => e is FfiEvent.Cancelled c && c.Session == sid),
                    TimeSpan.FromSeconds(20)),
                $"Cancelled of session {sid} was lost");
        }

        // Exactly one terminal critical event per session, and the final state of each session
        // (latest wins) is the terminal one.
        foreach (var id in opened)
        {
            var sid = id;
            Assert.Equal(1, rig.AllEvents.Count(e => e is FfiEvent.Cancelled c && c.Session == sid));
            Assert.True(
                SpinWait.SpinUntil(
                    () => rig.AllEvents.Any(e => e is FfiEvent.StateChanged { State: FfiSessionState.Cancelled } s && s.Session == sid),
                    TimeSpan.FromSeconds(10)),
                $"final state of session {sid} was not delivered");
        }

        Assert.Equal(0ul, rig.Core.EventStats().ListenerErrors);
    }

    private static bool IsConnected(SessionApi sessions, ulong id) =>
        sessions.List().Any(s => s.Id == id && s.State is FfiSessionState.Connected);
}
#endif
