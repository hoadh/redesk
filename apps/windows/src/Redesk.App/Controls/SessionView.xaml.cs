using System.Globalization;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Redesk.App.Interop;
using Redesk.App.Services;
using Redesk.App.ViewModels;

namespace Redesk.App.Controls;

/// <summary>
/// One remote session: a SwapChainPanel the native presenter draws into, keyboard/pointer capture,
/// a small toolbar and connecting/reconnecting/disconnected overlays. All state lives in
/// <see cref="SessionViewModel"/>; this class only translates WinUI events.
/// <para>
/// Lifecycle: Loaded + non-zero size -> <c>Attach</c>; SizeChanged / CompositionScaleChanged ->
/// <c>Resize</c>; Unloaded -> <c>Detach</c>. A TabView unloads inactive tabs, so switching tabs
/// detaches and re-attaches (the core requests a full refresh on attach).
/// </para>
/// <para>
/// Keys: PreviewKeyDown/Up (tunneling, so XAML shortcuts never see them) send the hardware scancode
/// and extended flag; CharacterReceived sends typed text. Keys are forwarded only when this control
/// itself has focus (not its toolbar buttons) and the session is connected; otherwise they are left
/// to XAML so Tab can leave the view. Pointer coordinates are view-local DIPs (the native layer maps
/// them to remote pixels with the presenter layout). Focus gain/loss tells the core which session owns
/// the clipboard and the keyboard grab. The grab's low-level hook runs natively in Rust.
/// </para>
/// </summary>
[System.Diagnostics.CodeAnalysis.SuppressMessage("Design", "CA1001", Justification = "XAML controls are not disposed; Unloaded detaches the view.")]
public sealed partial class SessionView : UserControl
{
    private readonly LocalCursor _cursor = new();
    private bool _loaded;
    private bool _pointerOver;
    private char _pendingHighSurrogate;

    public SessionView(SessionViewModel viewModel)
    {
        ViewModel = viewModel ?? throw new ArgumentNullException(nameof(viewModel));
        InitializeComponent();

        Loaded += OnLoaded;
        Unloaded += OnUnloaded;
        Panel.SizeChanged += (_, _) => OnGeometryChanged();
        Panel.CompositionScaleChanged += (_, _) => OnGeometryChanged();

        PreviewKeyDown += (_, e) => OnKey(e, down: true);
        PreviewKeyUp += (_, e) => OnKey(e, down: false);
        CharacterReceived += OnCharacterReceived;
        GotFocus += OnGotFocus;
        LostFocus += OnLostFocus;
        Panel.PointerEntered += (_, _) => SetPointerOver(true);
        Panel.PointerExited += (_, _) => SetPointerOver(false);
        viewModel.PropertyChanged += (_, e) =>
        {
            if (e.PropertyName is nameof(SessionViewModel.AcceptsInput) or nameof(SessionViewModel.IsAttached) or nameof(SessionViewModel.RenderError))
            {
                UpdateCursor();
            }
        };

        // Pointer input only counts over the picture: events over the toolbar buttons or the
        // overlays never reach the remote side.
        Panel.PointerMoved += OnPointer;
        Panel.PointerPressed += OnPointerPressed;
        Panel.PointerReleased += OnPointerReleased;
        Panel.PointerCanceled += OnPointerEnded;
        Panel.PointerCaptureLost += OnPointerEnded;
        Panel.PointerWheelChanged += OnPointerWheel;
    }

    public SessionViewModel ViewModel { get; }

    // ---- x:Bind helpers ------------------------------------------------------------------

#pragma warning disable CA1822 // x:Bind function bindings need instance members.
    internal string GrabLabel(bool grabbed) => grabbed ? "Keyboard grab: on" : "Keyboard grab: off";

    internal Visibility ConnectingVisibility(SessionOverlay o) => o == SessionOverlay.Connecting ? Visibility.Visible : Visibility.Collapsed;

    internal Visibility ReconnectingVisibility(SessionOverlay o) => o == SessionOverlay.Reconnecting ? Visibility.Visible : Visibility.Collapsed;

    internal Visibility DisconnectedVisibility(SessionOverlay o) => o == SessionOverlay.Disconnected ? Visibility.Visible : Visibility.Collapsed;

    internal Visibility HasText(string? s) => string.IsNullOrEmpty(s) ? Visibility.Collapsed : Visibility.Visible;

    internal string ReconnectText(uint attempt, uint max, ulong delayMs)
    {
        var seconds = Math.Max(1, (long)Math.Round(delayMs / 1000.0));
        var of = max > 0 ? string.Create(CultureInfo.InvariantCulture, $" of {max}") : string.Empty;
        return string.Create(CultureInfo.InvariantCulture, $"Attempt {attempt}{of}, next try in about {seconds} s");
    }
#pragma warning restore CA1822

    // ---- lifecycle and geometry ----------------------------------------------------------

    private void OnLoaded(object sender, RoutedEventArgs e)
    {
        _loaded = true;
        OnGeometryChanged();
        _ = Focus(FocusState.Programmatic); // keys and the clipboard follow the shown tab
    }

    private void OnUnloaded(object sender, RoutedEventArgs e)
    {
        _loaded = false;
        SetPointerOver(false);
        ViewModel.NotifyFocusLost();
        ViewModel.Detach();
    }

    private (uint W, uint H, ushort Scale)? PhysicalSize()
    {
        var sx = Panel.CompositionScaleX;
        if (!_loaded || Panel.ActualWidth < 1 || Panel.ActualHeight < 1 || !float.IsFinite(sx) || sx <= 0)
        {
            return null;
        }

        var w = (uint)Math.Clamp(Math.Round(Panel.ActualWidth * sx), 1, 16384);
        var h = (uint)Math.Clamp(Math.Round(Panel.ActualHeight * Panel.CompositionScaleY), 1, 16384);
        return (w, h, (ushort)Math.Clamp(Math.Round(sx * 100), 50, 500));
    }

    /// <summary>The panel pointer for the native bind, 0 once the view is unloaded (the bind is then skipped).</summary>
    private ulong CurrentPanelPointer() => _loaded ? SwapChainPanelInterop.GetPanelPointer(Panel) : 0;

    /// <summary>View size in DIPs (what pointer events are reported in); for the loopback smoke test.</summary>
    internal (double W, double H) PanelSizeDips() => (Panel.ActualWidth, Panel.ActualHeight);

    private void SetPointerOver(bool over)
    {
        _pointerOver = over;
        UpdateCursor();
    }

    /// <summary>The remote cursor is drawn by the presenter: hide the local one while it can be seen.</summary>
    private void UpdateCursor()
    {
        if (_pointerOver && ViewModel.AcceptsInput && ViewModel.IsAttached && ViewModel.RenderError is null)
        {
            _cursor.Hide();
        }
        else
        {
            _cursor.Show();
        }
    }

    internal bool LocalCursorHidden => _cursor.IsHidden;

    private async void OnGeometryChanged()
    {
        if (PhysicalSize() is not { } size)
        {
            return;
        }

        try
        {
            ViewModel.Resize(size.W, size.H, size.Scale);
            if (!ViewModel.IsAttached)
            {
                // A no-op while an attach is in flight, the session is over or its slot is gone;
                // the view model applies any resize that arrives meanwhile.
                await ViewModel.AttachAsync(CurrentPanelPointer, size.W, size.H, size.Scale);
            }
        }
#pragma warning disable CA1031 // async void UI handler: log, never crash the app.
        catch (Exception ex)
#pragma warning restore CA1031
        {
            CoreHost.Log($"session view attach failed: {ex.GetType().Name}");
        }
    }

    /// <summary>
    /// The top-level window was (de)activated. A deactivated window keeps its focused element and
    /// raises no <c>LostFocus</c>, so held keys would stay down on the remote side (Alt+Tab, Win key).
    /// On activation the native focus is restored only if this view still owns the XAML focus.
    /// </summary>
    internal void OnWindowActivationChanged(bool active)
    {
        if (!active)
        {
            _pendingHighSurrogate = '\0';
            ViewModel.NotifyWindowDeactivated();
        }
        else if (_loaded && XamlRoot is { } root && ReferenceEquals(FocusManager.GetFocusedElement(root), this))
        {
            ViewModel.NotifyWindowActivated();
        }
    }

    // ---- keyboard ------------------------------------------------------------------------

    /// <summary>True when the event came from this control itself (not from a toolbar button) and input is live.</summary>
    private bool ShouldForward(object originalSource) =>
        ReferenceEquals(originalSource, this) && ViewModel.AcceptsInput;

    private void OnKey(KeyRoutedEventArgs e, bool down)
    {
        if (!ShouldForward(e.OriginalSource))
        {
            return;
        }

        var status = e.KeyStatus;
        if (status.ScanCode is 0 or > 0xFF)
        {
            return; // no hardware scancode: leave the key to XAML
        }

        ViewModel.SendKey((ushort)status.ScanCode, status.IsExtendedKey, down);
        e.Handled = true;
    }

    private void OnCharacterReceived(UIElement sender, CharacterReceivedRoutedEventArgs e)
    {
        if (!ShouldForward(e.OriginalSource))
        {
            return;
        }

        var c = e.Character;
        if (char.IsHighSurrogate(c))
        {
            _pendingHighSurrogate = c;
            e.Handled = true;
            return;
        }

        string text;
        if (char.IsLowSurrogate(c))
        {
            if (_pendingHighSurrogate == '\0')
            {
                return;
            }

            text = new string([_pendingHighSurrogate, c]);
            _pendingHighSurrogate = '\0';
        }
        else if (char.IsControl(c))
        {
            return; // Enter, Tab, Backspace, Esc travel as scancodes
        }
        else
        {
            text = c.ToString();
        }

        ViewModel.SendText(text);
        e.Handled = true;
    }

    private void OnGotFocus(object sender, RoutedEventArgs e)
    {
        if (ReferenceEquals(e.OriginalSource, this))
        {
            ViewModel.NotifyFocusGained();
        }
    }

    private void OnLostFocus(object sender, RoutedEventArgs e)
    {
        if (ReferenceEquals(e.OriginalSource, this))
        {
            _pendingHighSurrogate = '\0';
            ViewModel.NotifyFocusLost(); // release held keys and buttons on the remote side
        }
    }

    // ---- pointer -------------------------------------------------------------------------

    private static PointerButtons ButtonsOf(PointerPointProperties p)
    {
        var buttons = PointerButtons.None;
        if (p.IsLeftButtonPressed)
        {
            buttons |= PointerButtons.Left;
        }

        if (p.IsRightButtonPressed)
        {
            buttons |= PointerButtons.Right;
        }

        if (p.IsMiddleButtonPressed)
        {
            buttons |= PointerButtons.Middle;
        }

        if (p.IsXButton1Pressed)
        {
            buttons |= PointerButtons.X1;
        }

        if (p.IsXButton2Pressed)
        {
            buttons |= PointerButtons.X2;
        }

        return buttons;
    }

    private void SendPointer(PointerRoutedEventArgs e)
    {
        var point = e.GetCurrentPoint(Panel);
        ViewModel.SendPointer((float)point.Position.X, (float)point.Position.Y, ButtonsOf(point.Properties));
    }

    private void OnPointer(object sender, PointerRoutedEventArgs e)
    {
        if (ViewModel.AcceptsInput)
        {
            SendPointer(e);
            e.Handled = true;
        }
    }

    private void OnPointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (!ViewModel.AcceptsInput)
        {
            return;
        }

        Focus(FocusState.Pointer); // keys follow the pointer into the session
        Panel.CapturePointer(e.Pointer);
        SendPointer(e);
        e.Handled = true;
    }

    private void OnPointerReleased(object sender, PointerRoutedEventArgs e)
    {
        if (ViewModel.AcceptsInput)
        {
            SendPointer(e);
            e.Handled = true;
        }

        Panel.ReleasePointerCapture(e.Pointer);
    }

    private void OnPointerEnded(object sender, PointerRoutedEventArgs e)
    {
        if (ViewModel.AcceptsInput)
        {
            SendPointer(e); // buttons are all up now
        }
    }

    private void OnPointerWheel(object sender, PointerRoutedEventArgs e)
    {
        if (!ViewModel.AcceptsInput)
        {
            return;
        }

        var props = e.GetCurrentPoint(Panel).Properties;
        var delta = (short)Math.Clamp(props.MouseWheelDelta, short.MinValue, short.MaxValue);
        if (props.IsHorizontalMouseWheel)
        {
            ViewModel.SendWheel(delta, 0);
        }
        else
        {
            ViewModel.SendWheel(0, delta);
        }

        e.Handled = true;
    }
}
