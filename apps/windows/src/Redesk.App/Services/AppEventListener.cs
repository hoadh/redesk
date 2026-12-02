using Redesk.Core.Ffi;
using Redesk.Core.Interop;

namespace Redesk.App.Services;

/// <summary>Core event listener: runs on Rust's delivery thread, only enqueues into the UI pump (never blocks, never throws).</summary>
public sealed class AppEventListener(EventPump<FfiEvent> pump) : EventListener
{
    private readonly EventPump<FfiEvent> _pump = pump ?? throw new ArgumentNullException(nameof(pump));

    public void OnEvent(FfiEvent @event) => _pump.Post(@event);
}
