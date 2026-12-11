// Minimal JSON reader / writer implementation.

#include "PanelJson.h"

#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>

namespace copper::panel {

namespace {

constexpr int kMaxDepth = 48;
constexpr std::size_t kMaxDocumentBytes = 8u * 1024u * 1024u;

const JsonValue &NullValue() {
    static const JsonValue value;
    return value;
}

} // namespace

class JsonParser {
public:
    JsonParser(std::string_view text, std::string *error) : mText(text), mError(error) {}

    bool ParseDocument(JsonValue &out) {
        if (mText.size() > kMaxDocumentBytes) {
            Fail("document too large");
            return false;
        }
        SkipWhitespace();
        if (!ParseValue(out, 0)) {
            return false;
        }
        SkipWhitespace();
        if (mIndex != mText.size()) {
            Fail("trailing content");
            return false;
        }
        return true;
    }

private:
    void Fail(const char *message) {
        if (mError != nullptr && mError->empty()) {
            *mError = message;
        }
    }

    void SkipWhitespace() {
        while (mIndex < mText.size()) {
            const char character = mText[mIndex];
            if (character == ' ' || character == '\t' || character == '\n' || character == '\r') {
                ++mIndex;
                continue;
            }
            break;
        }
    }

    bool Match(char expected) {
        if (mIndex < mText.size() && mText[mIndex] == expected) {
            ++mIndex;
            return true;
        }
        return false;
    }

    bool ParseValue(JsonValue &out, int depth) {
        if (depth > kMaxDepth) {
            Fail("document too deep");
            return false;
        }
        if (mIndex >= mText.size()) {
            Fail("unexpected end of document");
            return false;
        }
        const char character = mText[mIndex];
        switch (character) {
        case '{':
            return ParseObject(out, depth);
        case '[':
            return ParseArray(out, depth);
        case '"': {
            std::string value;
            if (!ParseString(value)) {
                return false;
            }
            out.mType = JsonValue::Type::String;
            out.mString = std::move(value);
            return true;
        }
        case 't':
            if (mText.compare(mIndex, 4, "true") == 0) {
                mIndex += 4;
                out.mType = JsonValue::Type::Bool;
                out.mBool = true;
                return true;
            }
            Fail("invalid literal");
            return false;
        case 'f':
            if (mText.compare(mIndex, 5, "false") == 0) {
                mIndex += 5;
                out.mType = JsonValue::Type::Bool;
                out.mBool = false;
                return true;
            }
            Fail("invalid literal");
            return false;
        case 'n':
            if (mText.compare(mIndex, 4, "null") == 0) {
                mIndex += 4;
                out.mType = JsonValue::Type::Null;
                return true;
            }
            Fail("invalid literal");
            return false;
        default:
            return ParseNumber(out);
        }
    }

    bool ParseObject(JsonValue &out, int depth) {
        if (!Match('{')) {
            Fail("expected object");
            return false;
        }
        out.mType = JsonValue::Type::Object;
        SkipWhitespace();
        if (Match('}')) {
            return true;
        }
        for (;;) {
            SkipWhitespace();
            std::string key;
            if (!ParseString(key)) {
                return false;
            }
            SkipWhitespace();
            if (!Match(':')) {
                Fail("expected ':'");
                return false;
            }
            SkipWhitespace();
            JsonValue value;
            if (!ParseValue(value, depth + 1)) {
                return false;
            }
            out.mMembers.emplace_back(std::move(key), std::move(value));
            SkipWhitespace();
            if (Match(',')) {
                continue;
            }
            if (Match('}')) {
                return true;
            }
            Fail("expected ',' or '}'");
            return false;
        }
    }

    bool ParseArray(JsonValue &out, int depth) {
        if (!Match('[')) {
            Fail("expected array");
            return false;
        }
        out.mType = JsonValue::Type::Array;
        SkipWhitespace();
        if (Match(']')) {
            return true;
        }
        for (;;) {
            SkipWhitespace();
            JsonValue value;
            if (!ParseValue(value, depth + 1)) {
                return false;
            }
            out.mItems.push_back(std::move(value));
            SkipWhitespace();
            if (Match(',')) {
                continue;
            }
            if (Match(']')) {
                return true;
            }
            Fail("expected ',' or ']'");
            return false;
        }
    }

    bool ParseNumber(JsonValue &out) {
        const std::size_t start = mIndex;
        if (mIndex < mText.size() && (mText[mIndex] == '-' || mText[mIndex] == '+')) {
            ++mIndex;
        }
        bool digits = false;
        while (mIndex < mText.size()) {
            const char character = mText[mIndex];
            if (character >= '0' && character <= '9') {
                digits = true;
                ++mIndex;
                continue;
            }
            if (character == '.' || character == 'e' || character == 'E' || character == '+' || character == '-') {
                ++mIndex;
                continue;
            }
            break;
        }
        if (!digits) {
            Fail("invalid number");
            return false;
        }
        const std::string literal(mText.substr(start, mIndex - start));
        char *end = nullptr;
        const double parsed = std::strtod(literal.c_str(), &end);
        if (end == nullptr || *end != '\0' || !std::isfinite(parsed)) {
            Fail("invalid number");
            return false;
        }
        out.mType = JsonValue::Type::Number;
        out.mNumber = parsed;
        return true;
    }

    bool ParseString(std::string &out) {
        if (!Match('"')) {
            Fail("expected string");
            return false;
        }
        out.clear();
        while (mIndex < mText.size()) {
            const char character = mText[mIndex];
            if (character == '"') {
                ++mIndex;
                return true;
            }
            if (character == '\\') {
                ++mIndex;
                if (mIndex >= mText.size()) {
                    break;
                }
                const char escape = mText[mIndex++];
                switch (escape) {
                case '"':
                    out.push_back('"');
                    break;
                case '\\':
                    out.push_back('\\');
                    break;
                case '/':
                    out.push_back('/');
                    break;
                case 'b':
                    out.push_back('\b');
                    break;
                case 'f':
                    out.push_back('\f');
                    break;
                case 'n':
                    out.push_back('\n');
                    break;
                case 'r':
                    out.push_back('\r');
                    break;
                case 't':
                    out.push_back('\t');
                    break;
                case 'u': {
                    unsigned int code = 0;
                    if (!ParseHex4(code)) {
                        return false;
                    }
                    if (code >= 0xD800u && code <= 0xDBFFu && mIndex + 1 < mText.size() && mText[mIndex] == '\\' &&
                        mText[mIndex + 1] == 'u') {
                        const std::size_t saved = mIndex;
                        mIndex += 2;
                        unsigned int low = 0;
                        if (ParseHex4(low) && low >= 0xDC00u && low <= 0xDFFFu) {
                            code = 0x10000u + ((code - 0xD800u) << 10) + (low - 0xDC00u);
                        } else {
                            mIndex = saved;
                            code = 0xFFFDu;
                        }
                    } else if (code >= 0xD800u && code <= 0xDFFFu) {
                        code = 0xFFFDu;
                    }
                    AppendUtf8(out, code);
                    break;
                }
                default:
                    Fail("invalid escape");
                    return false;
                }
                continue;
            }
            out.push_back(character);
            ++mIndex;
        }
        Fail("unterminated string");
        return false;
    }

    bool ParseHex4(unsigned int &out) {
        if (mIndex + 4 > mText.size()) {
            Fail("invalid unicode escape");
            return false;
        }
        unsigned int value = 0;
        for (int index = 0; index < 4; ++index) {
            const char character = mText[mIndex + static_cast<std::size_t>(index)];
            value <<= 4;
            if (character >= '0' && character <= '9') {
                value |= static_cast<unsigned int>(character - '0');
            } else if (character >= 'a' && character <= 'f') {
                value |= static_cast<unsigned int>(character - 'a' + 10);
            } else if (character >= 'A' && character <= 'F') {
                value |= static_cast<unsigned int>(character - 'A' + 10);
            } else {
                Fail("invalid unicode escape");
                return false;
            }
        }
        mIndex += 4;
        out = value;
        return true;
    }

    static void AppendUtf8(std::string &out, unsigned int code) {
        if (code < 0x80u) {
            out.push_back(static_cast<char>(code));
        } else if (code < 0x800u) {
            out.push_back(static_cast<char>(0xC0u | (code >> 6)));
            out.push_back(static_cast<char>(0x80u | (code & 0x3Fu)));
        } else if (code < 0x10000u) {
            out.push_back(static_cast<char>(0xE0u | (code >> 12)));
            out.push_back(static_cast<char>(0x80u | ((code >> 6) & 0x3Fu)));
            out.push_back(static_cast<char>(0x80u | (code & 0x3Fu)));
        } else {
            out.push_back(static_cast<char>(0xF0u | (code >> 18)));
            out.push_back(static_cast<char>(0x80u | ((code >> 12) & 0x3Fu)));
            out.push_back(static_cast<char>(0x80u | ((code >> 6) & 0x3Fu)));
            out.push_back(static_cast<char>(0x80u | (code & 0x3Fu)));
        }
    }

    std::string_view mText;
    std::size_t mIndex = 0;
    std::string *mError = nullptr;
};

const JsonValue *JsonValue::Find(std::string_view key) const {
    if (mType != Type::Object) {
        return nullptr;
    }
    for (const auto &member : mMembers) {
        if (member.first == key) {
            return &member.second;
        }
    }
    return nullptr;
}

const JsonValue &JsonValue::At(std::string_view key) const {
    const JsonValue *value = Find(key);
    return value != nullptr ? *value : NullValue();
}

std::string JsonValue::GetString(std::string_view key, std::string_view fallback) const {
    const JsonValue *value = Find(key);
    if (value == nullptr || !value->IsString()) {
        return std::string(fallback);
    }
    return value->String();
}

double JsonValue::GetNumber(std::string_view key, double fallback) const {
    const JsonValue *value = Find(key);
    if (value == nullptr || !value->IsNumber()) {
        return fallback;
    }
    return value->Number();
}

bool JsonValue::GetBool(std::string_view key, bool fallback) const {
    const JsonValue *value = Find(key);
    if (value == nullptr || !value->IsBool()) {
        return fallback;
    }
    return value->Bool();
}

bool JsonValue::Parse(std::string_view text, JsonValue &out, std::string *error) {
    if (error != nullptr) {
        error->clear();
    }
    JsonValue result;
    JsonParser parser(text, error);
    if (!parser.ParseDocument(result)) {
        return false;
    }
    out = std::move(result);
    return true;
}

void JsonWriter::Separator() {
    if (mAfterKey) {
        mAfterKey = false;
        return;
    }
    if (mFirst.empty()) {
        return;
    }
    if (mFirst.back()) {
        mFirst.back() = false;
    } else {
        mText.push_back(',');
    }
}

void JsonWriter::BeginObject() {
    Separator();
    mText.push_back('{');
    mFirst.push_back(true);
}

void JsonWriter::EndObject() {
    mText.push_back('}');
    if (!mFirst.empty()) {
        mFirst.pop_back();
    }
}

void JsonWriter::BeginArray() {
    Separator();
    mText.push_back('[');
    mFirst.push_back(true);
}

void JsonWriter::EndArray() {
    mText.push_back(']');
    if (!mFirst.empty()) {
        mFirst.pop_back();
    }
}

void JsonWriter::Key(std::string_view key) {
    Separator();
    AppendEscaped(key);
    mText.push_back(':');
    mAfterKey = true;
}

void JsonWriter::String(std::string_view value) {
    Separator();
    AppendEscaped(value);
}

void JsonWriter::Number(double value) {
    Separator();
    char buffer[40];
    if (value == static_cast<double>(static_cast<long long>(value)) && std::fabs(value) < 1.0e15) {
        std::snprintf(buffer, sizeof(buffer), "%lld", static_cast<long long>(value));
    } else {
        std::snprintf(buffer, sizeof(buffer), "%.17g", value);
    }
    mText.append(buffer);
}

void JsonWriter::Bool(bool value) {
    Separator();
    mText.append(value ? "true" : "false");
}

void JsonWriter::Null() {
    Separator();
    mText.append("null");
}

void JsonWriter::KeyString(std::string_view key, std::string_view value) {
    Key(key);
    String(value);
}

void JsonWriter::KeyNumber(std::string_view key, double value) {
    Key(key);
    Number(value);
}

void JsonWriter::KeyBool(std::string_view key, bool value) {
    Key(key);
    Bool(value);
}

std::string JsonWriter::Take() {
    std::string result;
    result.swap(mText);
    mFirst.clear();
    mAfterKey = false;
    return result;
}

void JsonWriter::AppendEscaped(std::string_view value) {
    mText.push_back('"');
    for (const char character : value) {
        const unsigned char byte = static_cast<unsigned char>(character);
        switch (character) {
        case '"':
            mText.append("\\\"");
            break;
        case '\\':
            mText.append("\\\\");
            break;
        case '\n':
            mText.append("\\n");
            break;
        case '\r':
            mText.append("\\r");
            break;
        case '\t':
            mText.append("\\t");
            break;
        default:
            if (byte < 0x20u) {
                char buffer[8];
                std::snprintf(buffer, sizeof(buffer), "\\u%04x", static_cast<unsigned int>(byte));
                mText.append(buffer);
            } else {
                mText.push_back(character);
            }
            break;
        }
    }
    mText.push_back('"');
}

} // namespace copper::panel
