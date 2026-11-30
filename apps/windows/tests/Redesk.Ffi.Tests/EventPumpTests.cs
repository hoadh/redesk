using System.Collections.Concurrent;
using Redesk.Core.Interop;
using Xunit;

namespace Redesk.Ffi.Tests;

/// <summary>EventPump without FFI: a dedicated thread stands in for the UI DispatcherQueue.</summary>
public sealed class EventPumpTests : IDisposable
{
    private readonly BlockingCollection<Action> _uiQueue = [];
    private readonly Thread _uiThread;

    public EventPumpTests()
    {
        _uiThread = new Thread(() =>
        {
            foreach (var work in _uiQueue.GetConsumingEnumerable())
            {
                work();
            }
        })
        { IsBackground = true, Name = "fake-ui" };
        _uiThread.Start();
    }

    public void Dispose()
    {
        _uiQueue.CompleteAdding();
        _uiThread.Join();
        _uiQueue.Dispose();
    }

    private bool Schedule(Action work) => _uiQueue.TryAdd(work);

    [Fact]
    public void Many_producers_never_strand_an_item()
    {
        // Regression (review H1): after the last Post, every item must be handled without any
        // further Post to "wake" the pump. Many short bursts maximize drain/post interleavings.
        const int producers = 8;
        const int perProducer = 20_000;
        var lastSeen = new long[producers];
        var outOfOrder = 0;
        var pump = new EventPump<(int Producer, long Seq)>(Schedule, e =>
        {
            if (e.Seq != lastSeen[e.Producer] + 1)
            {
                outOfOrder++;
            }

            lastSeen[e.Producer] = e.Seq;
        }, _ => { }, maxBatch: 64);

        Parallel.For(0, producers, p =>
        {
            for (long i = 1; i <= perProducer; i++)
            {
                Assert.True(pump.Post((p, i)));
                if (i % 97 == 0)
                {
                    Thread.Yield(); // let the drain catch up so the queue repeatedly runs empty
                }
            }
        });

        Assert.True(SpinWait.SpinUntil(() => pump.Handled == producers * perProducer, TimeSpan.FromSeconds(20)),
            $"stranded: handled {pump.Handled} of {producers * perProducer}");
        Assert.Equal(0, outOfOrder);
        Assert.All(lastSeen, v => Assert.Equal(perProducer, v));
    }

    [Fact]
    public void Throwing_handler_is_reported_and_pump_continues()
    {
        var errors = new ConcurrentQueue<Exception>();
        var handled = new ConcurrentQueue<int>();
        var pump = new EventPump<int>(Schedule, n =>
        {
            if (n == 2)
            {
                throw new InvalidOperationException("boom");
            }

            handled.Enqueue(n);
        }, errors.Enqueue);

        for (var n = 0; n < 5; n++)
        {
            pump.Post(n);
        }

        Assert.True(SpinWait.SpinUntil(() => pump.Handled + pump.HandlerErrors == 5, TimeSpan.FromSeconds(5)));
        Assert.Equal([0, 1, 3, 4], handled.ToArray());
        Assert.Single(errors);
    }

    [Fact]
    public void Throwing_scheduler_does_not_wedge_the_pump()
    {
        var calls = 0;
        var errors = new ConcurrentQueue<Exception>();
        var pump = new EventPump<int>(work =>
        {
            if (Interlocked.Increment(ref calls) == 1)
            {
                throw new InvalidOperationException("dispatcher shutting down");
            }

            return Schedule(work);
        }, _ => { }, errors.Enqueue);

        pump.Post(1); // scheduler throws: reported, flag reset
        pump.Post(2); // must schedule again and drain both
        Assert.True(SpinWait.SpinUntil(() => pump.Handled == 2, TimeSpan.FromSeconds(5)));
        Assert.Single(errors);
    }

    [Fact]
    public void Post_after_complete_is_rejected_and_not_counted()
    {
        var pump = new EventPump<int>(Schedule, _ => { }, _ => { });
        Assert.True(pump.Post(1));
        pump.Complete();
        Assert.False(pump.Post(2));
        Assert.True(SpinWait.SpinUntil(() => pump.Handled == 1, TimeSpan.FromSeconds(5)));
        Assert.Equal(1, pump.Posted);
    }
}
