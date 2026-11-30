using System.Threading.Channels;

namespace Redesk.Core.Interop;

/// <summary>
/// Moves events from Rust callback threads to a consumer thread (the UI thread in the app).
/// <para>
/// Producers call <see cref="Post"/> from any thread: it writes to an unbounded channel and, only
/// when the pump is idle, schedules ONE drain through <c>schedule</c> (DispatcherQueue.TryEnqueue
/// in the app). The drain handles every queued item. This keeps working while the window is
/// minimized or the screen is locked, unlike CompositionTarget.Rendering (red-team RT#8).
/// </para>
/// Handler exceptions are caught and reported; they never reach Rust or stop the pump.
/// </summary>
public sealed class EventPump<T>
{
    private readonly Channel<T> _channel = Channel.CreateUnbounded<T>(
        // SingleReader=false: only the multi-reader unbounded channel supports Count.
        new UnboundedChannelOptions { SingleReader = false, SingleWriter = false });

    private readonly Func<Action, bool> _schedule;
    private readonly Action<T> _handler;
    private readonly Action<Exception> _onError;
    private readonly int _maxBatch;
    private int _scheduled;
    private long _posted;
    private long _handled;
    private long _errors;

    /// <param name="schedule">Runs the drain on the consumer thread; returns false if it could not.</param>
    /// <param name="handler">Handles one item on the consumer thread.</param>
    /// <param name="onError">Receives handler and scheduler exceptions (log them; never rethrow).</param>
    /// <param name="maxBatch">Items per drain before yielding back to the consumer's queue.</param>
    public EventPump(Func<Action, bool> schedule, Action<T> handler, Action<Exception> onError, int maxBatch = 4096)
    {
        _schedule = schedule ?? throw new ArgumentNullException(nameof(schedule));
        _handler = handler ?? throw new ArgumentNullException(nameof(handler));
        _onError = onError ?? throw new ArgumentNullException(nameof(onError));
        _maxBatch = maxBatch > 0 ? maxBatch : throw new ArgumentOutOfRangeException(nameof(maxBatch));
    }

    public long Posted => Interlocked.Read(ref _posted);

    public long Handled => Interlocked.Read(ref _handled);

    public long HandlerErrors => Interlocked.Read(ref _errors);

    /// <summary>Thread-safe, non-blocking. Called on Rust callback threads. Returns false after <see cref="Complete"/>.</summary>
    public bool Post(T item)
    {
        if (!_channel.Writer.TryWrite(item))
        {
            return false;
        }

        Interlocked.Increment(ref _posted);
        ScheduleDrainIfIdle();
        return true;
    }

    /// <summary>Stops accepting items; items already queued are still drained.</summary>
    public void Complete() => _channel.Writer.TryComplete();

    private void ScheduleDrainIfIdle()
    {
        if (Interlocked.CompareExchange(ref _scheduled, 1, 0) != 0)
        {
            return; // a drain is pending or running and will see this item
        }

        bool scheduled;
        try
        {
            scheduled = _schedule(Drain);
        }
#pragma warning disable CA1031 // A throwing scheduler must not wedge the pump or reach Rust.
        catch (Exception ex)
#pragma warning restore CA1031
        {
            _onError(ex);
            scheduled = false;
        }

        if (!scheduled)
        {
            Interlocked.Exchange(ref _scheduled, 0); // consumer gone; next Post retries
        }
    }

    private void Drain()
    {
        var count = 0;
        while (count < _maxBatch && _channel.Reader.TryRead(out var item))
        {
            count++;
            try
            {
                _handler(item);
                Interlocked.Increment(ref _handled);
            }
#pragma warning disable CA1031 // A handler failure must never escape the pump.
            catch (Exception ex)
#pragma warning restore CA1031
            {
                Interlocked.Increment(ref _errors);
                _onError(ex);
            }
        }

        // Full fence (not Volatile.Write): the flag store must not be reordered after the Count
        // load below, or a producer that saw the flag still set and this drain that saw an empty
        // queue would both skip scheduling, stranding the item (review H1).
        Interlocked.Exchange(ref _scheduled, 0);
        // Items posted during the drain (or left by the batch limit) need another drain.
        if (_channel.Reader.Count > 0)
        {
            ScheduleDrainIfIdle();
        }
    }
}
