using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Redesk.App.Services;
using Redesk.App.ViewModels;
using Redesk.Core.Ffi;

namespace Redesk.App.Views;

/// <summary>
/// Development-only quick connect (diagnostics builds): host/port/user/protocol -> [dev] profile ->
/// session tab. Compiled out of non-diagnostics builds (see Redesk.App.csproj).
/// </summary>
public sealed partial class DevQuickConnectPage : Page
{
    private readonly QuickConnectService _service;
    private readonly Action<SessionViewModel> _onOpened;

    public DevQuickConnectPage(QuickConnectService service, Action<SessionViewModel> onOpened)
    {
        _service = service ?? throw new ArgumentNullException(nameof(service));
        _onOpened = onOpened ?? throw new ArgumentNullException(nameof(onOpened));
        InitializeComponent();
    }

    private FfiProtocol SelectedProtocol =>
        ((ProtocolBox.SelectedItem as ComboBoxItem)?.Tag as string) switch
        {
            "Vnc" => FfiProtocol.Vnc,
            "Ssh" => FfiProtocol.Ssh,
            _ => FfiProtocol.Rdp,
        };

    private void OnProtocolChanged(object sender, SelectionChangedEventArgs e)
    {
        if (PortBox is not null)
        {
            PortBox.Value = SelectedProtocol switch
            {
                FfiProtocol.Vnc => 5900,
                FfiProtocol.Ssh => 22,
                _ => 3389,
            };
        }
    }

    private async void OnConnectClick(object sender, RoutedEventArgs e)
    {
        var port = double.IsNaN(PortBox.Value) ? 0 : (int)PortBox.Value;
        var request = new QuickConnectRequest(SelectedProtocol, HostBox.Text, port, UserBox.Text);
        if (QuickConnectService.Validate(request) is { } problem)
        {
            StatusText.Text = problem;
            return;
        }

        ConnectButton.IsEnabled = false;
        StatusText.Text = "Connecting...";
        try
        {
            var session = await _service.ConnectAsync(request);
            StatusText.Text = string.Empty;
            _onOpened(session);
        }
        catch (UniffiException ex)
        {
            StatusText.Text = MessageKeys.Describe(ex);
        }
        finally
        {
            ConnectButton.IsEnabled = true;
        }
    }
}
