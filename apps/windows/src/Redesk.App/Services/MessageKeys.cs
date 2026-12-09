using Redesk.Core.Ffi;

namespace Redesk.App.Services;

/// <summary>
/// English fallback text for the core's string-table keys (<c>disconnect.*</c>, <c>error.*</c>).
/// A real string table arrives with the shell (phase 10); unknown keys render as the key itself.
/// Server-provided text never goes through here: it is shown only via <see cref="FfiServerText.Display"/>.
/// </summary>
public static class MessageKeys
{
    private static readonly Dictionary<string, string> Texts = new(StringComparer.Ordinal)
    {
        ["disconnect.user_requested"] = "The session was closed.",
        ["disconnect.server_closed"] = "The remote computer closed the connection.",
        ["disconnect.network_lost"] = "The network connection was lost.",
        ["disconnect.connect_failed"] = "Could not connect to the remote computer.",
        ["disconnect.auth_failed"] = "Authentication failed.",
        ["disconnect.trust_rejected"] = "The remote computer's identity was not trusted.",
        ["disconnect.downgrade_blocked"] = "The connection was blocked because the remote computer offered weaker security than before.",
        ["disconnect.timeout"] = "The remote computer did not respond in time.",
        ["disconnect.protocol_error"] = "The remote computer sent data that could not be understood.",
        ["disconnect.invalid_profile"] = "The connection settings are not valid.",
        ["disconnect.internal_error"] = "An internal error ended the session.",
        ["disconnect.vnc.unencrypted_refused"] = "This VNC server only accepts an unencrypted password. Connect through an SSH tunnel, or allow unencrypted connections in the profile.",
        ["disconnect.vnc.anon_tls_unsupported"] = "This VNC server only offers anonymous TLS, which cannot be verified. Connect through an SSH tunnel, or configure the server for VeNCrypt X509.",
        ["disconnect.vnc.auth_stripped"] = "The server did not ask for a password although this profile expects one. The connection was stopped in case someone removed the authentication.",
        ["disconnect.vnc.plain_refused"] = "This VNC server asks for a password without encryption (VeNCrypt Plain). That is not supported.",
        ["disconnect.vnc.apple_auth_only"] = "This Mac only offers Apple sign-in, which is not supported yet. On the Mac, open Screen Sharing settings and turn on \"VNC viewers may control screen with password\".",
        ["error.not_found"] = "The item no longer exists.",
        ["error.invalid_input"] = "The value is not valid.",
        ["error.io"] = "A file could not be read or written.",
        ["error.corrupt"] = "A data file is unreadable.",
        ["error.secret"] = "The credential store reported an error.",
        ["error.conflict"] = "The change conflicts with another one.",
        ["error.cancelled"] = "The operation was cancelled.",
        ["error.unsupported"] = "This is not supported yet.",
        ["error.internal"] = "An internal error occurred.",
        ["error.timeout"] = "The operation timed out.",
    };

    public static string Text(string? key) =>
        key is not null && Texts.TryGetValue(key, out var text) ? text : key ?? string.Empty;

    /// <summary>String-table key of a core exception (never contains secrets); null for other exceptions.</summary>
    public static string? KeyOf(Exception ex) => ex switch
    {
        CoreException.NotFound e => e.messageKey,
        CoreException.InvalidInput e => e.messageKey,
        CoreException.Io e => e.messageKey,
        CoreException.Corrupt e => e.messageKey,
        CoreException.Secret e => e.messageKey,
        CoreException.Conflict e => e.messageKey,
        CoreException.Cancelled e => e.messageKey,
        CoreException.Unsupported e => e.messageKey,
        CoreException.Internal e => e.messageKey,
        CoreException.Timeout e => e.messageKey,
        _ => null,
    };

    /// <summary>User-facing text for a failed FFI call.</summary>
    public static string Describe(Exception ex) => Text(KeyOf(ex) ?? "error.internal");
}
