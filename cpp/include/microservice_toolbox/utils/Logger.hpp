// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Canonical 11-level non-owning Logger interface for C++17 with automatic
// call-site source-location capture (__builtin_FILE, __builtin_LINE,
// __builtin_FUNCTION) across std::shared_ptr<Logger> polymorphism.
// Failure Policy: Returns shared zero-alloc NoOpLogger singleton on nullptr.
//
// DATA FLOW:
// C++ Caller -> Logger::Info/Warning/...(msg, SourceLocation) -> Sink / UniLogAdapter
//
// KEY PARAMETERS:
// - SourceLocation: Call-site file, line, and function captured automatically in C++17.
// - Logger: 11-level canonical abstract interface (Debug..Critical).
// -----------------------------------------------------------------------------

#ifndef MICROSERVICE_TOOLBOX_UTILS_LOGGER_HPP
#define MICROSERVICE_TOOLBOX_UTILS_LOGGER_HPP

#include <iostream>
#include <memory>
#include <string>

#if defined(__clang__) || defined(__GNUC__) || (defined(_MSC_VER) && _MSC_VER >= 1927)
#define MT_BUILTIN_FILE __builtin_FILE()
#define MT_BUILTIN_LINE __builtin_LINE()
#define MT_BUILTIN_FUNC __builtin_FUNCTION()
#else
#define MT_BUILTIN_FILE "unknown"
#define MT_BUILTIN_LINE 0
#define MT_BUILTIN_FUNC "unknown"
#endif

namespace microservice_toolbox {
namespace utils {

// -----------------------------------------------------------------------------

struct SourceLocation {
    const char* file;
    int line;
    const char* func;

    constexpr SourceLocation(
        const char* f = MT_BUILTIN_FILE,
        int l = MT_BUILTIN_LINE,
        const char* fn = MT_BUILTIN_FUNC) noexcept
        : file(f), line(l), func(fn) {}
};

// -----------------------------------------------------------------------------

inline std::string DeriveCppModule(const char* file) {
    if (!file || *file == '\0') {
        return "cpp";
    }
    std::string path(file);
    for (char& ch : path) {
        if (ch == '\\') {
            ch = '/';
        }
    }
    std::size_t slash = path.find_last_of('/');
    std::string base = (slash == std::string::npos) ? path : path.substr(slash + 1);
    std::size_t dot = base.find_last_of('.');
    if (dot != std::string::npos && dot > 0) {
        base = base.substr(0, dot);
    }
    return base.empty() ? "cpp" : base;
}

// -----------------------------------------------------------------------------

/**
 * Canonical 11-level non-owning Logger interface matching Go, Python, and Rust.
 * Defaulted SourceLocation captures caller file, line, and function at the call site.
 */
class Logger {
public:
    virtual ~Logger() = default;

    virtual void Debug(const std::string& msg, SourceLocation loc = SourceLocation()) = 0;
    virtual void Stream(const std::string& msg, SourceLocation loc = SourceLocation()) = 0;
    virtual void Info(const std::string& msg, SourceLocation loc = SourceLocation()) = 0;
    virtual void Logon(const std::string& msg, SourceLocation loc = SourceLocation()) = 0;
    virtual void Logout(const std::string& msg, SourceLocation loc = SourceLocation()) = 0;
    virtual void Trade(const std::string& msg, SourceLocation loc = SourceLocation()) = 0;
    virtual void Schedule(const std::string& msg, SourceLocation loc = SourceLocation()) = 0;
    virtual void Report(const std::string& msg, SourceLocation loc = SourceLocation()) = 0;
    virtual void Warning(const std::string& msg, SourceLocation loc = SourceLocation()) = 0;
    virtual void Error(const std::string& msg, SourceLocation loc = SourceLocation()) = 0;
    virtual void Critical(const std::string& msg, SourceLocation loc = SourceLocation()) = 0;
};

// -----------------------------------------------------------------------------

class NoOpLogger : public Logger {
public:
    void Debug(const std::string&, SourceLocation = SourceLocation()) override {}
    void Stream(const std::string&, SourceLocation = SourceLocation()) override {}
    void Info(const std::string&, SourceLocation = SourceLocation()) override {}
    void Logon(const std::string&, SourceLocation = SourceLocation()) override {}
    void Logout(const std::string&, SourceLocation = SourceLocation()) override {}
    void Trade(const std::string&, SourceLocation = SourceLocation()) override {}
    void Schedule(const std::string&, SourceLocation = SourceLocation()) override {}
    void Report(const std::string&, SourceLocation = SourceLocation()) override {}
    void Warning(const std::string&, SourceLocation = SourceLocation()) override {}
    void Error(const std::string&, SourceLocation = SourceLocation()) override {}
    void Critical(const std::string&, SourceLocation = SourceLocation()) override {}
};

// -----------------------------------------------------------------------------

/**
 * Standard output logger for debugging and CLI diagnostics.
 */
class StdOutLogger : public Logger {
public:
    void Debug(const std::string& msg, SourceLocation = SourceLocation()) override { std::cout << "[DEBUG] " << msg << std::endl; }
    void Stream(const std::string& msg, SourceLocation = SourceLocation()) override { std::cout << "[STREAM] " << msg << std::endl; }
    void Info(const std::string& msg, SourceLocation = SourceLocation()) override { std::cout << "[INFO] " << msg << std::endl; }
    void Logon(const std::string& msg, SourceLocation = SourceLocation()) override { std::cout << "[LOGON] " << msg << std::endl; }
    void Logout(const std::string& msg, SourceLocation = SourceLocation()) override { std::cout << "[LOGOUT] " << msg << std::endl; }
    void Trade(const std::string& msg, SourceLocation = SourceLocation()) override { std::cout << "[TRADE] " << msg << std::endl; }
    void Schedule(const std::string& msg, SourceLocation = SourceLocation()) override { std::cout << "[SCHEDULE] " << msg << std::endl; }
    void Report(const std::string& msg, SourceLocation = SourceLocation()) override { std::cout << "[REPORT] " << msg << std::endl; }
    void Warning(const std::string& msg, SourceLocation = SourceLocation()) override { std::cout << "[WARNING] " << msg << std::endl; }
    void Error(const std::string& msg, SourceLocation = SourceLocation()) override { std::cerr << "[ERROR] " << msg << std::endl; }
    void Critical(const std::string& msg, SourceLocation = SourceLocation()) override { std::cerr << "[CRITICAL] " << msg << std::endl; }
};

// -----------------------------------------------------------------------------

inline std::shared_ptr<Logger> EnsureSafeLogger(std::shared_ptr<Logger> logger) {
    if (logger) {
        return logger;
    }
    static const std::shared_ptr<Logger> kDefaultNoOp = std::make_shared<NoOpLogger>();
    return kDefaultNoOp;
}

} // namespace utils
} // namespace microservice_toolbox

#endif // MICROSERVICE_TOOLBOX_UTILS_LOGGER_HPP
