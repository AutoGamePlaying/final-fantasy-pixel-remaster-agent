#if FF5
using System;
using System.Text.Json.Nodes;
using Il2CppInterop.Runtime.InteropTypes.Arrays;
using Last.Interpreter;

namespace FfprBridge;

/// <summary>
/// 0.14.11: scenario flags and the variables written by <c>Calc</c>. FF5 does not keep a parsed
/// <c>OwnedFlag</c> / <c>ScenarioFlag</c> list in <c>UserDataManager</c>: its <c>saveData</c> is a
/// <c>UserSaveData</c> whose flag fields are already-serialized strings. The live values are in
/// <c>Last.Interpreter.DataStorage.instance</c>: <c>scenario</c> is a bit table, <c>global</c> /
/// <c>area</c> / <c>map</c> / <c>script</c> are the <c>Calc</c> variable arrays. The
/// <c>DataStorage.Category</c> enum names the four scenario banks
/// (<c>kScenarioFlag1</c> … <c>kScenarioFlag4</c>) and <c>kFlagSegment</c> is the width of one
/// bank, so <c>Get(category, index)</c> is the game's own read path. Read only: nothing here
/// sets a flag or writes a variable.
/// </summary>
internal static partial class GameState
{
    private const int DefaultFlagBankWidth = 512;
    private const int MaxFlagBankWidth = 4096;

    private static readonly string[] ScenarioFlagKinds =
    {
        "ScenarioFlag1",
        "ScenarioFlag2",
        "ScenarioFlag3",
        "ScenarioFlag4",
    };

    /// <summary>
    /// <c>{"ready": true, "flags": {"ScenarioFlag1[0]": 1, ...}, "banks": {"ScenarioFlag1": [0, 3]},
    /// "variables": {"ScenarioVariable[0]": 3, ...}, "total": 2048, "variableTotal": 1024}</c>.
    /// <c>flags</c> holds every valid index as 0/1 so a caller can tell "unset" from "unreadable";
    /// <c>banks</c> is the same read as per-bank lists of the set indices (the compact form).
    /// When <c>DataStorage</c> does not exist yet the answer is <c>{"ready": false}</c>.
    /// </summary>
    public static JsonObject ScenarioFlags()
    {
        var storage = DataStorage.instance;
        if (storage == null)
        {
            return new JsonObject { ["ready"] = false };
        }
        var width = FlagBankWidth(storage);
        var flags = new JsonObject();
        var banks = new JsonObject();
        var categories = new[]
        {
            DataStorage.Category.kScenarioFlag1,
            DataStorage.Category.kScenarioFlag2,
            DataStorage.Category.kScenarioFlag3,
            DataStorage.Category.kScenarioFlag4,
        };
        var total = 0;
        for (var bank = 0; bank < categories.Length; bank++)
        {
            var kind = ScenarioFlagKinds[bank];
            var setIndices = new JsonArray();
            for (var index = 0; index < width; index++)
            {
                int value;
                try
                {
                    value = storage.Get(categories[bank], index);
                }
                catch (Exception)
                {
                    // An index outside this build's table; the rest of the bank is still read.
                    continue;
                }
                var bit = value == 0 ? 0 : 1;
                flags[$"{kind}[{index}]"] = bit;
                if (bit == 1)
                {
                    setIndices.Add(index);
                }
                total++;
            }
            banks[kind] = setIndices;
        }
        var variables = ScenarioVariables(storage, out var variableTotal);
        if (total == 0 && variableTotal == 0)
        {
            // DataStorage exists but neither table is usable yet (title screen, loading).
            return new JsonObject { ["ready"] = false };
        }
        return new JsonObject
        {
            ["ready"] = true,
            ["flags"] = flags,
            ["banks"] = banks,
            ["variables"] = variables,
            ["total"] = total,
            ["variableTotal"] = variableTotal,
        };
    }

    /// <summary>
    /// One scenario bank's width. <c>kFlagSegment</c> is the game's own segment size; the bit
    /// table length is a fallback, and 512 keeps the old FF5 tables readable if both are 0.
    /// </summary>
    private static int FlagBankWidth(DataStorage storage)
    {
        var width = 0;
        try
        {
            width = DataStorage.kFlagSegment;
        }
        catch (Exception)
        {
        }
        if (width <= 0)
        {
            try
            {
                width = (storage.scenario?.length ?? 0) / ScenarioFlagKinds.Length;
            }
            catch (Exception)
            {
            }
        }
        if (width <= 0)
        {
            width = DefaultFlagBankWidth;
        }
        return Math.Min(width, MaxFlagBankWidth);
    }

    /// <summary>
    /// The four <c>Calc</c> variable tables the game serializes: Scenario (global), AreaLocal,
    /// MapLocal and ScriptLocal. Every slot is reported, including zero, so a missing key means
    /// the table itself was unreadable rather than "still zero".
    /// </summary>
    private static JsonObject ScenarioVariables(DataStorage storage, out int total)
    {
        var variables = new JsonObject();
        total = 0;
        try
        {
            AddVariables(variables, "ScenarioVariable", storage.global, ref total);
        }
        catch (Exception)
        {
            // Leave this table out; the other three are still worth reading.
        }
        try
        {
            AddVariables(variables, "AreaLocalVariable", storage.area, ref total);
        }
        catch (Exception)
        {
        }
        try
        {
            AddVariables(variables, "MapLocalVariable", storage.map, ref total);
        }
        catch (Exception)
        {
        }
        try
        {
            AddVariables(variables, "ScriptLocalVariable", storage.script, ref total);
        }
        catch (Exception)
        {
        }
        return variables;
    }

    private static void AddVariables(
        JsonObject target,
        string kind,
        Il2CppStructArray<int> values,
        ref int total)
    {
        if (values == null)
        {
            return;
        }
        for (var index = 0; index < values.Length; index++)
        {
            try
            {
                target[$"{kind}[{index}]"] = values[index];
                total++;
            }
            catch (Exception)
            {
                // One unreadable slot must not hide the rest of the table.
            }
        }
    }
}
#endif
