// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Top-level C++17 logger facade re-exporting the 11-level non-owning Logger
// interface, automatic SourceLocation capture, and header-only UniLogAdapter.
// Failure Policy: Returns shared NoOpLogger singleton on nullptr; UniLogAdapter
// safely forwards call-site metadata to any UniLog-compatible backend.
//
// DATA FLOW:
// Log Calls (Debug..Critical) with SourceLocation -> UniLogAdapter / Logger -> Sink
//
// KEY PARAMETERS:
// - Logger: Abstract 11-level interface matching ecosystem universal logging contract.
// - UniLogAdapter<TUniLog>: Template bridge forwarding automatic call-site metadata
//   to universal-logger's log_with_metadata without hard header coupling.
// -----------------------------------------------------------------------------

#ifndef MICROSERVICE_TOOLBOX_LOGGER_LOGGER_HPP
#define MICROSERVICE_TOOLBOX_LOGGER_LOGGER_HPP

#include <memory>
#include <string>

#include "../utils/Logger.hpp"

namespace microservice_toolbox {
namespace logger {

// -----------------------------------------------------------------------------

using SourceLocation = utils::SourceLocation;
using Logger = utils::Logger;
using NoOpLogger = utils::NoOpLogger;
using StdOutLogger = utils::StdOutLogger;

inline std::shared_ptr<Logger> EnsureSafeLogger(std::shared_ptr<Logger> l) {
    return utils::EnsureSafeLogger(std::move(l));
}

// -----------------------------------------------------------------------------

/**
 * Header-only adapter bridging any UniLog-compatible object (exposing
 * log_with_metadata(int level, msg, file, line, func, module)) to the canonical
 * 11-level microservice_toolbox::logger::Logger interface with automatic
 * call-site file, line, function, and derived module metadata propagation.
 */
template <typename TUniLog>
class UniLogAdapter : public Logger {
public:
    explicit UniLogAdapter(TUniLog& backend) : backend_(backend) {}

    void Debug(const std::string& msg, SourceLocation loc = SourceLocation()) override {
        dispatch(1, msg, loc);
    }
    void Stream(const std::string& msg, SourceLocation loc = SourceLocation()) override {
        dispatch(2, msg, loc);
    }
    void Info(const std::string& msg, SourceLocation loc = SourceLocation()) override {
        dispatch(3, msg, loc);
    }
    void Logon(const std::string& msg, SourceLocation loc = SourceLocation()) override {
        dispatch(4, msg, loc);
    }
    void Logout(const std::string& msg, SourceLocation loc = SourceLocation()) override {
        dispatch(5, msg, loc);
    }
    void Trade(const std::string& msg, SourceLocation loc = SourceLocation()) override {
        dispatch(6, msg, loc);
    }
    void Schedule(const std::string& msg, SourceLocation loc = SourceLocation()) override {
        dispatch(7, msg, loc);
    }
    void Report(const std::string& msg, SourceLocation loc = SourceLocation()) override {
        dispatch(8, msg, loc);
    }
    void Warning(const std::string& msg, SourceLocation loc = SourceLocation()) override {
        dispatch(9, msg, loc);
    }
    void Error(const std::string& msg, SourceLocation loc = SourceLocation()) override {
        dispatch(10, msg, loc);
    }
    void Critical(const std::string& msg, SourceLocation loc = SourceLocation()) override {
        dispatch(11, msg, loc);
    }

private:
    void dispatch(int level, const std::string& msg, SourceLocation loc) {
        const char* file = (loc.file && *loc.file) ? loc.file : "unknown";
        const char* func = (loc.func && *loc.func) ? loc.func : "unknown";
        backend_.log_with_metadata(
            level,
            msg,
            file,
            std::to_string(loc.line),
            func,
            utils::DeriveCppModule(file));
    }

    TUniLog& backend_;
};

// -----------------------------------------------------------------------------

} // namespace logger
} // namespace microservice_toolbox

#endif // MICROSERVICE_TOOLBOX_LOGGER_LOGGER_HPP
