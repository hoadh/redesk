using System.Security.Cryptography;

namespace Redesk.Core.Interop;

/// <summary>Result of verifying the native core library before the first FFI call.</summary>
public enum NativeLibraryStatus
{
    Ok,
    Missing,
    HashMismatch,
}

/// <summary>
/// Verifies that the redesk_ffi.dll next to the app is the exact dll the bindings were generated
/// from (SHA-256 embedded at build time). A mismatch means a corrupted or replaced install: the
/// app must show a "reinstall" dialog and make no FFI call (calling would be undefined behavior).
/// </summary>
public static class NativeLibraryGuard
{
    public const string DllName = "redesk_ffi.dll";

    public static string ExpectedSha256 => NativeBuildInfo.NativeDllSha256;

    public static bool DiagnosticsBuild => NativeBuildInfo.Diagnostics;

    public static NativeLibraryStatus Verify(string? directory = null) =>
        Verify(Path.Combine(directory ?? AppContext.BaseDirectory, DllName), ExpectedSha256);

    public static NativeLibraryStatus Verify(string dllPath, string expectedSha256)
    {
        if (!File.Exists(dllPath))
        {
            return NativeLibraryStatus.Missing;
        }

        using var stream = File.OpenRead(dllPath);
        var actual = Convert.ToHexStringLower(SHA256.HashData(stream));
        return string.Equals(actual, expectedSha256, StringComparison.OrdinalIgnoreCase)
            ? NativeLibraryStatus.Ok
            : NativeLibraryStatus.HashMismatch;
    }
}
