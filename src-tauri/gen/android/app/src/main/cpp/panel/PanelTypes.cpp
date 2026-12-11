// String and parsing helpers shared by the panel.

#include "PanelTypes.h"

#include <cctype>
#include <cstdio>
#include <cstdlib>

namespace copper::panel {

namespace {

char LowerAscii(char value) {
    return static_cast<char>(std::tolower(static_cast<unsigned char>(value)));
}

} // namespace

bool ContainsIgnoreCase(std::string_view haystack, std::string_view needle) {
    if (needle.empty()) {
        return true;
    }
    if (needle.size() > haystack.size()) {
        return false;
    }
    const std::size_t limit = haystack.size() - needle.size();
    for (std::size_t start = 0; start <= limit; ++start) {
        bool matched = true;
        for (std::size_t offset = 0; offset < needle.size(); ++offset) {
            if (LowerAscii(haystack[start + offset]) != LowerAscii(needle[offset])) {
                matched = false;
                break;
            }
        }
        if (matched) {
            return true;
        }
    }
    return false;
}

std::string ToLowerAscii(std::string_view value) {
    std::string result(value);
    for (char &character : result) {
        character = LowerAscii(character);
    }
    return result;
}

std::string SanitizeUtf8(std::string_view value) {
    std::string result;
    result.reserve(value.size());
    std::size_t index = 0;
    while (index < value.size()) {
        const unsigned char lead = static_cast<unsigned char>(value[index]);
        int length = 0;
        if (lead < 0x80u) {
            length = 1;
        } else if ((lead & 0xE0u) == 0xC0u) {
            length = 2;
        } else if ((lead & 0xF0u) == 0xE0u) {
            length = 3;
        } else if ((lead & 0xF8u) == 0xF0u) {
            length = 4;
        }
        if (length == 0 || index + static_cast<std::size_t>(length) > value.size()) {
            result.push_back('?');
            ++index;
            continue;
        }
        bool valid = true;
        for (int offset = 1; offset < length; ++offset) {
            const unsigned char continuation = static_cast<unsigned char>(value[index + static_cast<std::size_t>(offset)]);
            if ((continuation & 0xC0u) != 0x80u) {
                valid = false;
                break;
            }
        }
        if (!valid) {
            result.push_back('?');
            ++index;
            continue;
        }
        // Reject overlong encodings and surrogates so Java string creation stays sane.
        if (length == 2 && lead < 0xC2u) {
            result.push_back('?');
            ++index;
            continue;
        }
        if (length == 3 && lead == 0xE0u && (static_cast<unsigned char>(value[index + 1]) & 0xE0u) == 0x80u) {
            result.push_back('?');
            ++index;
            continue;
        }
        if (length == 3 && lead == 0xEDu && (static_cast<unsigned char>(value[index + 1]) & 0xE0u) == 0xA0u) {
            result.push_back('?');
            ++index;
            continue;
        }
        result.append(value.substr(index, static_cast<std::size_t>(length)));
        index += static_cast<std::size_t>(length);
    }
    return result;
}

std::string TrimAscii(std::string_view value) {
    std::size_t begin = 0;
    std::size_t end = value.size();
    while (begin < end && std::isspace(static_cast<unsigned char>(value[begin])) != 0) {
        ++begin;
    }
    while (end > begin && std::isspace(static_cast<unsigned char>(value[end - 1])) != 0) {
        --end;
    }
    return std::string(value.substr(begin, end - begin));
}

std::vector<std::string> SplitString(std::string_view value, char separator) {
    std::vector<std::string> parts;
    std::size_t start = 0;
    while (start <= value.size()) {
        const std::size_t position = value.find(separator, start);
        if (position == std::string_view::npos) {
            parts.emplace_back(value.substr(start));
            break;
        }
        parts.emplace_back(value.substr(start, position - start));
        start = position + 1;
    }
    return parts;
}

bool ParseFloat(std::string_view value, float &out) {
    const std::string trimmed = TrimAscii(value);
    if (trimmed.empty()) {
        return false;
    }
    char *end = nullptr;
    const float parsed = std::strtof(trimmed.c_str(), &end);
    if (end == nullptr || *end != '\0' || !std::isfinite(parsed)) {
        return false;
    }
    out = parsed;
    return true;
}

bool ParseInt(std::string_view value, int &out) {
    const std::string trimmed = TrimAscii(value);
    if (trimmed.empty()) {
        return false;
    }
    char *end = nullptr;
    const long parsed = std::strtol(trimmed.c_str(), &end, 10);
    if (end == nullptr || *end != '\0') {
        return false;
    }
    if (parsed < -2147483647L || parsed > 2147483647L) {
        return false;
    }
    out = static_cast<int>(parsed);
    return true;
}

std::string FormatFloat(float value) {
    char buffer[64];
    std::snprintf(buffer, sizeof(buffer), "%g", static_cast<double>(value));
    return buffer;
}

std::string FormatInt(int value) {
    char buffer[32];
    std::snprintf(buffer, sizeof(buffer), "%d", value);
    return buffer;
}

} // namespace copper::panel
