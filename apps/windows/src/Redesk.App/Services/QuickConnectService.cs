using System.Globalization;
using Redesk.App.ViewModels;
using Redesk.Core.Ffi;

namespace Redesk.App.Services;

/// <summary>Input of the development quick-connect page. Holds no secret: passwords arrive through the normal credentials prompt.</summary>
public sealed record QuickConnectRequest(FfiProtocol Protocol, string Host, int Port, string Username);

/// <summary>
/// Development helper: finds or creates a "[dev]" profile for host/port/user and opens it. Reuses an
/// existing profile with the same generated name so repeated connects do not pile up profiles.
/// </summary>
public sealed class QuickConnectService(IProfileApi profiles, SessionRegistry sessions)
{
    private readonly IProfileApi _profiles = profiles ?? throw new ArgumentNullException(nameof(profiles));
    private readonly SessionRegistry _sessions = sessions ?? throw new ArgumentNullException(nameof(sessions));

    /// <summary>Returns an error message for an invalid request, or null when it is valid.</summary>
    public static string? Validate(QuickConnectRequest request)
    {
        ArgumentNullException.ThrowIfNull(request);
        var host = request.Host.Trim();
        if (host.Length is 0 or > 253 || host.Any(c => char.IsWhiteSpace(c) || char.IsControl(c)))
        {
            return "Enter a host name or IP address (no spaces).";
        }

        if (request.Port is < 1 or > 65535)
        {
            return "Port must be between 1 and 65535.";
        }

        return request.Username.Trim().Length > 256 ? "User name is too long." : null;
    }

    public static string ProfileName(QuickConnectRequest request)
    {
        ArgumentNullException.ThrowIfNull(request);
        var user = request.Username.Trim();
        var at = user.Length > 0 ? user + "@" : string.Empty;
        var protocol = request.Protocol.ToString().ToUpperInvariant();
        return string.Create(CultureInfo.InvariantCulture, $"[dev] {protocol} {at}{request.Host.Trim()}:{request.Port}");
    }

    /// <exception cref="ArgumentException">The request failed <see cref="Validate"/>.</exception>
    /// <exception cref="UniffiException">The core refused the profile or the open.</exception>
    public async Task<SessionViewModel> ConnectAsync(QuickConnectRequest request)
    {
        if (Validate(request) is { } problem)
        {
            throw new ArgumentException(problem, nameof(request));
        }

        var name = ProfileName(request);
        var profile = (await _profiles.List()).FirstOrDefault(p => string.Equals(p.Name, name, StringComparison.Ordinal));
        if (profile is null)
        {
            var created = _profiles.NewProfile(name, request.Protocol, request.Host.Trim());
            profile = await _profiles.Save(created with { Port = (ushort)request.Port, Username = request.Username.Trim() });
        }

        return await _sessions.OpenAsync(profile.Id, profile.Name);
    }
}
