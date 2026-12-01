using System.Reflection;
using System.Text.RegularExpressions;
using Redesk.Core.Ffi;
using Xunit;

namespace Redesk.Ffi.Tests;

/// <summary>
/// Contract: no secret and no typed text is ever a property of an FFI record or enum variant.
/// Generated C# records print every property in <c>ToString()</c>, so one log call or exception
/// message would leak it. Secrets travel as plain method parameters (<c>PromptApi.Respond*</c>,
/// <c>SessionApi.SendText</c>).
/// </summary>
public class NoSecretsInRecordsTests
{
    private static readonly Regex SecretLike =
        new("password|passphrase|secret|answer|otp|token|cookie", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);

    private static IEnumerable<Type> FfiDataTypes() =>
        typeof(RedeskCore).Assembly.GetTypes()
            .Where(t => t.Namespace == "Redesk.Core.Ffi" && (t.IsPublic || t.IsNestedPublic))
            .Where(t => t.GetMethod("PrintMembers", BindingFlags.Instance | BindingFlags.NonPublic) is not null);

    [Fact]
    public void No_ffi_record_property_is_named_like_a_secret()
    {
        var offenders = FfiDataTypes()
            .SelectMany(t => t.GetProperties(BindingFlags.Instance | BindingFlags.Public)
                .Where(p => p.PropertyType != typeof(bool) && SecretLike.IsMatch(p.Name))
                .Select(p => $"{t.FullName}.{p.Name}"))
            .ToArray();

        Assert.Empty(offenders);
    }

    [Fact]
    public void Input_and_prompt_response_variants_carry_no_free_text()
    {
        var inputVariants = typeof(FfiInputEvent).GetNestedTypes().Concat(typeof(FfiPromptResponse).GetNestedTypes());
        var offenders = inputVariants
            .SelectMany(t => t.GetProperties(BindingFlags.Instance | BindingFlags.Public)
                .Where(p => p.PropertyType == typeof(string) || p.PropertyType == typeof(string[])
                    || p.PropertyType == typeof(List<string>) || p.PropertyType == typeof(IReadOnlyList<string>))
                .Select(p => $"{t.FullName}.{p.Name}"))
            .ToArray();

        Assert.Empty(offenders);
    }

    [Fact]
    public void The_scan_sees_the_generated_records()
    {
        // Guards the guard: the reflection filter must actually find FFI records.
        var names = FfiDataTypes().Select(t => t.Name).ToArray();
        Assert.Contains(nameof(CoreConfig), names);
        Assert.Contains(nameof(FfiDisconnectReason), names);
    }
}
