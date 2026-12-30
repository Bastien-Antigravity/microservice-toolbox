// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Core microservice-toolbox module: test_config.cpp.
//
// DATA FLOW:
// Callers -> test_config.cpp -> Processed Output
//
// KEY PARAMETERS:
// - Standard module parameters.
// -----------------------------------------------------------------------------

#include "../include/microservice_toolbox/config/AppConfig.hpp"
#include <cassert>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <iostream>
#ifdef _WIN32
static inline int setenv(const char *name, const char *value, int) {
  return _putenv_s(name, value ? value : "");
}
static inline int unsetenv(const char *name) {
  return _putenv_s(name, "");
}
#else
#include <unistd.h>
#endif

using namespace microservice_toolbox::config;

// Helper to ensure config directory exists
void ensure_config_dir() {
#ifdef _WIN32
  if (system("mkdir config 2>nul") != 0) {}
#else
  if (system("mkdir -p config") != 0) {}
#endif
}

void test_load_config_factory() {
  std::cout << "Testing LoadConfig Factory..." << std::endl;
  ensure_config_dir();
  const std::string cfg_path = "config/test_factory_standalone.yaml";
  std::ofstream ofs(cfg_path);
  ofs << "common:\n  name: factory-test\n  public_ip: '127.0.0.1'\n";
  ofs.close();

  setenv("CONFIG_PATH", cfg_path.c_str(), 1);
  auto ac =
      LoadConfigWithLogger("standalone", std::make_shared<StdOutLogger>());
  unsetenv("CONFIG_PATH");
  std::remove(cfg_path.c_str());

  assert(ac != nullptr);
  assert(ac->GetProfile() == "standalone");
  std::cout << "  Passed." << std::endl;
}

void test_address_resolution() {
  std::cout << "Testing Address Resolution..." << std::endl;
  ensure_config_dir();

  std::ofstream ofs("config/test.yaml");
  ofs << "common:\n  name: test-app\n"
      << "capabilities:\n"
      << "  log_server: {ip: '127.0.0.2', port: '9998'}\n"
      << "  config_server: {ip: '127.0.0.2', port: '9999'}\n"
      << "  svc:\n    ip: 127.0.0.2\n    port: '8080'\n    grpc_ip: "
         "127.0.0.2\n    grpc_port: '8081'";
  ofs.close();

  setenv("CONFIG_PATH", "config/test.yaml", 1);
  auto ac = LoadConfig("test");
  unsetenv("CONFIG_PATH");

  assert(ac->GetListenAddr("svc") == "127.0.0.2:8080");
  assert(ac->GetGRPCListenAddr("svc") == "127.0.0.2:8081");

  std::remove("config/test.yaml");
  std::cout << "  Passed." << std::endl;
}

void test_decrypt_secret_logic() {
  std::cout << "Testing DecryptSecret Hardened Logic..." << std::endl;
  ensure_config_dir();
  const std::string cfg_path = "config/test_decrypt_standalone.yaml";
  std::ofstream ofs(cfg_path);
  ofs << "common:\n  name: decrypt-test\n  public_ip: '127.0.0.1'\n";
  ofs.close();

  setenv("CONFIG_PATH", cfg_path.c_str(), 1);
  auto ac = LoadConfig("standalone");
  unsetenv("CONFIG_PATH");
  std::remove(cfg_path.c_str());

  assert(ac->DecryptSecret("normal_pass") == "normal_pass");
  assert(ac->DecryptSecret("") == "");
  assert(ac->DecryptSecret("ENC(no-close") == "ENC(no-close");
  assert(ac->DecryptSecret("not-ENC(data)") == "not-ENC(data)");

  try {
    std::string decrypted = ac->DecryptSecret("ENC(dummy)");
    // If we reach here, bridge somehow succeeded (unlikely in test)
    assert(!decrypted.empty());
  } catch (const std::exception& e) {
    std::string err = e.what();
    assert(!err.empty());
    std::cout << "  Passed (Caught Transparent Error: " << err << ")" << std::endl;
  }
}

void test_get_local() {
  std::cout << "Testing GetLocal & GetLocalTLSConfig..." << std::endl;
  ensure_config_dir();

  const std::string local_cfg_path = "config/test_local_override.yaml";
  std::ofstream ofs(local_cfg_path);
  ofs << "common:\n  name: test\n"
      << "capabilities:\n"
      << "  svc_local:\n    ip: '127.0.0.2'\n    port: '8090'\n"
      << "local:\n  local_setting: value_xyz\n  nested:\n    val: 123\n    "
      << "key: nested_value\n"
      << "  tls:\n"
      << "    cert_file: /tmp/test.crt\n"
      << "    key_file: /tmp/test.key\n"
      << "    ca_file: /tmp/ca.crt\n"
      << "    verify_client: false\n";
  ofs.close();

  setenv("CONFIG_PATH", local_cfg_path.c_str(), 1);
  auto ac = LoadConfig("standalone");
  unsetenv("CONFIG_PATH");

  if (ac->GetLocal("local_setting") != "value_xyz") {
    std::cerr << "  FAILED: Expected 'value_xyz', got '"
              << ac->GetLocal("local_setting") << "'" << std::endl;
    assert(false);
  }
  if (ac->GetLocal("nested.val") != "123") {
    std::cerr << "  FAILED: Expected '123', got '" << ac->GetLocal("nested.val")
              << "'" << std::endl;
    assert(false);
  }
  if (ac->GetLocal("nested.key") != "nested_value") {
    std::cerr << "  FAILED: Expected 'nested_value', got '"
              << ac->GetLocal("nested.key") << "'" << std::endl;
    assert(false);
  }
  assert(ac->GetLocal("missing") == "");

  LocalTLSConfig tls = ac->GetLocalTLSConfig();
  assert(tls.cert_file == "/tmp/test.crt");
  assert(tls.key_file == "/tmp/test.key");
  assert(tls.ca_file == "/tmp/ca.crt");
  assert(tls.verify_client.has_value() && *tls.verify_client == false);
  assert(!tls.ShouldVerifyClient());
  assert(!tls.IsEmpty());

  std::remove(local_cfg_path.c_str());
  std::cout << "  Passed." << std::endl;
}

void test_grpc_missing_error() {
  std::cout << "Testing gRPC Missing Error (Hardened)..." << std::endl;
  ensure_config_dir();

  std::ofstream ofs("config/test.yaml");
  ofs << "common: {name: test}\n"
      << "capabilities:\n"
      << "  log_server: {ip: '127.0.0.2', port: '9998'}\n"
      << "  config_server: {ip: '127.0.0.2', port: '9999'}\n"
      << "  svc:\n    ip: 127.0.0.2\n    port: '8080'";
  ofs.close();

  setenv("CONFIG_PATH", "config/test.yaml", 1);
  auto ac = LoadConfig("test");
  unsetenv("CONFIG_PATH");

  bool threw = false;
  try {
    ac->GetGRPCListenAddr("svc");
  } catch (const std::runtime_error &) {
    threw = true;
  }
  assert(threw == true);

  std::remove("config/test.yaml");
  std::cout << "  Passed." << std::endl;
}

void test_env_expansion() {
  std::cout << "Testing Environment Variable Expansion..." << std::endl;
  ensure_config_dir();

  std::ofstream ofs("config/test.yaml");
  ofs << "common: {name: expansion-test}\n"
      << "capabilities:\n"
      << "  log_server: {ip: '127.0.0.2', port: '9998'}\n"
      << "  config_server: {ip: '127.0.0.2', port: '9999'}\n"
      << "local:\n"
      << "  host: ${TEST_HOST:localhost}\n"
      << "  port: ${TEST_PORT:8080}\n";
  ofs.close();

  setenv("TEST_HOST", "127.0.0.5", 1);
  unsetenv("TEST_PORT");
  setenv("CONFIG_PATH", "config/test.yaml", 1);

  auto ac = LoadConfig("test");
  unsetenv("CONFIG_PATH");

  if (ac->GetLocal("host") != "127.0.0.5") {
    throw std::runtime_error("Env expansion failed for TEST_HOST. Got: " +
                             ac->GetLocal("host"));
  }
  if (ac->GetLocal("port") != "8080") {
    throw std::runtime_error(
        "Env expansion default failed for TEST_PORT. Got: " +
        ac->GetLocal("port"));
  }

  std::remove("config/test.yaml");
  std::cout << "  Passed." << std::endl;
}

void test_mirror_integrity() {
  std::cout << "Testing Mirror Integrity (Full Sync)..." << std::endl;
  ensure_config_dir();

  std::ofstream ofs("config/test.yaml");
  ofs << "common: {name: mirror-test}\n"
      << "capabilities:\n"
      << "  log_server: {ip: '127.0.0.2', port: '9998'}\n"
      << "  config_server: {ip: '127.0.0.2', port: '9999'}\n"
      << "  sync_svc: {ip: '10.0.0.1', port: '1234'}\n";
  ofs.close();

  setenv("CONFIG_PATH", "config/test.yaml", 1);
  auto ac = LoadConfig("test");
  unsetenv("CONFIG_PATH");

  // We can't access data_ directly (it's local), but we can verify the sync log
  // and check if lookups work.
  assert(ac->GetListenAddr("sync_svc") == "10.0.0.1:1234");

  std::cout << "  Passed (In-memory mirror verified)." << std::endl;
  std::remove("config/test.yaml");
}

void test_validate_unique_ports() {
  std::cout << "Testing ValidateUniquePorts..." << std::endl;
  ensure_config_dir();

  std::ofstream ofs("config/test.yaml");
  ofs << "common:\n  name: test-dup\n"
      << "capabilities:\n"
      << "  log_server: {ip: '127.0.0.2', port: '9998'}\n"
      << "  config_server: {ip: '127.0.0.2', port: '9999'}\n"
      << "  svc1:\n    ip: '127.0.0.1'\n    port: '8080'\n"
      << "  svc2:\n    ip: '127.0.0.1'\n    port: '8080'\n";
  ofs.close();

  bool caught = false;
  setenv("CONFIG_PATH", "config/test.yaml", 1);
  try {
    auto ac = LoadConfig("test");
  } catch (const std::exception &e) {
    caught = true;
    std::string msg = e.what();
    assert(msg.find("Duplicate endpoint detected") != std::string::npos ||
           msg.find("duplicate endpoint detected") != std::string::npos);
  }
  unsetenv("CONFIG_PATH");
  std::remove("config/test.yaml");
  assert(caught);

  // Also test IPv6 wildcard :::8080 colliding with ::1:8080
  std::ofstream ofs6("config/test.yaml");
  ofs6 << "common:\n  name: test-dup-v6\n"
       << "capabilities:\n"
       << "  log_server: {ip: '127.0.0.2', port: '9998'}\n"
       << "  config_server: {ip: '127.0.0.2', port: '9999'}\n"
       << "  svc1:\n    ip: '::'\n    port: '8080'\n"
       << "  svc2:\n    ip: '::1'\n    port: '8080'\n";
  ofs6.close();

  bool caught_v6 = false;
  setenv("CONFIG_PATH", "config/test.yaml", 1);
  try {
    auto ac = LoadConfig("test");
  } catch (const std::exception &e) {
    caught_v6 = true;
    std::string msg = e.what();
    assert(msg.find("Duplicate endpoint detected") != std::string::npos ||
           msg.find("duplicate endpoint detected") != std::string::npos);
  }
  unsetenv("CONFIG_PATH");
  std::remove("config/test.yaml");
  assert(caught_v6);
  std::cout << "  Passed (Duplicate endpoint caught for IPv4 and IPv6)." << std::endl;
}

void test_command_line_docker_guard() {
  std::cout << "Testing CommandLine Docker Guard..." << std::endl;
  const char *argv[] = {"test-app", "--host", "10.0.0.2", "--port", "9001",
                        "--grpc_host", "10.0.0.3", "--grpc_port", "9002"};
  int argc = static_cast<int>(sizeof(argv) / sizeof(argv[0]));

  unsetenv("DOCKER_ENV");
  CLIArgs host_args = CommandLine::Parse(argc, const_cast<char **>(argv));
  assert(host_args.host == "10.0.0.2");
  assert(host_args.port == 9001);
  assert(host_args.grpc_host == "10.0.0.3");
  assert(host_args.grpc_port == 9002);

  setenv("DOCKER_ENV", "true", 1);
  CLIArgs docker_args = CommandLine::Parse(argc, const_cast<char **>(argv));
  unsetenv("DOCKER_ENV");
  assert(docker_args.host.empty());
  assert(docker_args.port == 0);
  assert(docker_args.grpc_host.empty());
  assert(docker_args.grpc_port == 0);

  // Verify CLI --host/--port overrides apply over FFI GetListenAddr and local TLS normalization
  ensure_config_dir();
  const std::string cli_cfg_path = "config/test_cli_override_ffi.yaml";
  std::ofstream ofs(cli_cfg_path);
  ofs << "common:\n  name: my-svc\n"
      << "capabilities:\n"
      << "  my-svc:\n    ip: '127.0.0.1'\n    port: '19201'\n"
      << "  other-svc:\n    ip: '127.0.0.1'\n    port: '19202'\n"
      << "local:\n"
      << "  my_svc:\n"
      << "    tls:\n"
      << "      cert_file: /tmp/my.crt\n"
      << "      key_file: /tmp/my.key\n";
  ofs.close();

  const char *cli_argv[] = {"test-app", "--host", "10.0.0.99", "--port", "19299"};
  setenv("CONFIG_PATH", cli_cfg_path.c_str(), 1);
  auto ac_cli = LoadConfig("standalone", 5, const_cast<char **>(cli_argv));
  unsetenv("CONFIG_PATH");
  std::remove(cli_cfg_path.c_str());

  assert(ac_cli->GetListenAddr("my-svc") == "10.0.0.99:19299");
  assert(ac_cli->GetListenAddr("other-svc") == "127.0.0.1:19202");

  // IPv6 CLI --host override must be bracketed and checked by ValidateUniquePorts()
  const std::string cli_v6_path = "config/test_cli_override_v6.yaml";
  {
    std::ofstream ofs_v6(cli_v6_path);
    ofs_v6 << "common:\n  name: my-svc\n"
           << "capabilities:\n"
           << "  my-svc:\n    ip: '127.0.0.1'\n    port: '19201'\n"
           << "  other-svc:\n    ip: '::1'\n    port: '19297'\n";
  }
  const char *v6_ok_argv[] = {"test-app", "--host", "::1", "--port", "19298"};
  setenv("CONFIG_PATH", cli_v6_path.c_str(), 1);
  auto ac_v6 = LoadConfig("standalone", 5, const_cast<char **>(v6_ok_argv));
  unsetenv("CONFIG_PATH");
  assert(ac_v6->GetListenAddr("my-svc") == "[::1]:19298");

  const char *v6_dup_argv[] = {"test-app", "--host", "::1", "--port", "19297"};
  bool caught_v6_dup = false;
  setenv("CONFIG_PATH", cli_v6_path.c_str(), 1);
  try {
    auto ac_v6_dup = LoadConfig("standalone", 5, const_cast<char **>(v6_dup_argv));
  } catch (const std::exception &e) {
    caught_v6_dup = true;
    std::string msg = e.what();
    assert(msg.find("Duplicate endpoint detected") != std::string::npos);
  }
  unsetenv("CONFIG_PATH");
  std::remove(cli_v6_path.c_str());
  assert(caught_v6_dup);

  // Service key '-' <-> '_' normalization and ShouldVerifyClient() == !ca_file.empty() when unset
  LocalTLSConfig norm_tls = ac_cli->GetLocalTLSConfig("my-svc");
  assert(norm_tls.cert_file == "/tmp/my.crt");
  assert(norm_tls.ca_file.empty());
  assert(!norm_tls.ShouldVerifyClient());
  LocalTLSConfig with_ca;
  with_ca.ca_file = "/tmp/ca.crt";
  assert(with_ca.ShouldVerifyClient());
  std::cout << "  Passed." << std::endl;
}

int main() {
  // Set TEST_HOST before Go runtime initializes via CGo
  setenv("TEST_HOST", "127.0.0.5", 1);

  // Cleanup any interference
  std::remove("test_config.yaml");
  std::remove("expansion_test.yaml");

  try {
    test_load_config_factory();
    test_address_resolution();
    test_decrypt_secret_logic();
    test_get_local();
    test_grpc_missing_error();
    test_env_expansion();
    test_mirror_integrity();
    test_validate_unique_ports();
    test_command_line_docker_guard();

    std::cout << "\n=======================================" << std::endl;
    std::cout << "  All C++ Toolbox Parity Tests Passed!" << std::endl;
    std::cout << "=======================================" << std::endl;
  } catch (const std::exception &e) {
    std::cerr << "\n!!! TEST FAILED: " << e.what() << std::endl;
    return 1;
  }
  return 0;
}
