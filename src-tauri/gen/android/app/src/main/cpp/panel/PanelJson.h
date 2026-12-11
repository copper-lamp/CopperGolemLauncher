// Minimal JSON reader / writer for the panel.
//
// The panel deliberately avoids the upstream JSON dependency: the preloader
// target fetches it at configure time and the panel must stay buildable from
// plain C++20 sources. Only the subset the panel needs is implemented (objects,
// arrays, strings, numbers, booleans, null) with depth and size limits so a
// hostile schema cannot exhaust the stack.

#pragma once

#include <cstdint>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace copper::panel {

class JsonValue {
public:
    enum class Type { Null, Bool, Number, String, Array, Object };

    JsonValue() = default;

    [[nodiscard]] Type GetType() const { return mType; }
    [[nodiscard]] bool IsNull() const { return mType == Type::Null; }
    [[nodiscard]] bool IsBool() const { return mType == Type::Bool; }
    [[nodiscard]] bool IsNumber() const { return mType == Type::Number; }
    [[nodiscard]] bool IsString() const { return mType == Type::String; }
    [[nodiscard]] bool IsArray() const { return mType == Type::Array; }
    [[nodiscard]] bool IsObject() const { return mType == Type::Object; }

    [[nodiscard]] bool Bool(bool fallback = false) const { return mType == Type::Bool ? mBool : fallback; }
    [[nodiscard]] double Number(double fallback = 0.0) const { return mType == Type::Number ? mNumber : fallback; }
    [[nodiscard]] const std::string &String() const { return mString; }
    [[nodiscard]] const std::vector<JsonValue> &Items() const { return mItems; }
    [[nodiscard]] const std::vector<std::pair<std::string, JsonValue>> &Members() const { return mMembers; }

    [[nodiscard]] const JsonValue *Find(std::string_view key) const;
    [[nodiscard]] const JsonValue &At(std::string_view key) const;

    [[nodiscard]] std::string GetString(std::string_view key, std::string_view fallback = {}) const;
    [[nodiscard]] double GetNumber(std::string_view key, double fallback = 0.0) const;
    [[nodiscard]] bool GetBool(std::string_view key, bool fallback = false) const;

    /** Parses [text]; returns false and fills [error] when the document is invalid. */
    static bool Parse(std::string_view text, JsonValue &out, std::string *error = nullptr);

private:
    friend class JsonParser;

    Type mType = Type::Null;
    bool mBool = false;
    double mNumber = 0.0;
    std::string mString;
    std::vector<JsonValue> mItems;
    std::vector<std::pair<std::string, JsonValue>> mMembers;
};

/** Streaming writer used for preferences and diagnostics. */
class JsonWriter {
public:
    void BeginObject();
    void EndObject();
    void BeginArray();
    void EndArray();
    void Key(std::string_view key);
    void String(std::string_view value);
    void Number(double value);
    void Bool(bool value);
    void Null();

    /** Convenience: `key` followed by a value. */
    void KeyString(std::string_view key, std::string_view value);
    void KeyNumber(std::string_view key, double value);
    void KeyBool(std::string_view key, bool value);

    [[nodiscard]] const std::string &Text() const { return mText; }
    std::string Take();

private:
    void Separator();
    void AppendEscaped(std::string_view value);

    std::string mText;
    std::vector<bool> mFirst;
    bool mAfterKey = false;
};

} // namespace copper::panel
