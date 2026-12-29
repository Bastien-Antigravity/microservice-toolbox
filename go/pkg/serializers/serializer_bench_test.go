// -----------------------------------------------------------------------------
// ESSENTIAL PROCESS:
// Reproducible micro-benchmarks measuring JSONSerializer and BinSerializer
// (MessagePack) marshal/unmarshal throughput and allocations on a representative
// structured market/service payload.
//
// DATA FLOW:
// go test -bench=. -benchmem ./go/pkg/serializers -> ns/op, B/op, allocs/op
//
// KEY PARAMETERS:
// - b: Standard Go testing.B benchmark harness.
// -----------------------------------------------------------------------------

package serializers

import (
	"testing"
)

// -----------------------------------------------------------------------------

type benchPayload struct {
	EventID   string  `json:"event_id" msgpack:"event_id"`
	Symbol    string  `json:"symbol" msgpack:"symbol"`
	Exchange  string  `json:"exchange" msgpack:"exchange"`
	Timestamp int64   `json:"timestamp" msgpack:"timestamp"`
	Price     float64 `json:"price" msgpack:"price"`
	Quantity  float64 `json:"quantity" msgpack:"quantity"`
	Side      string  `json:"side" msgpack:"side"`
	Sequence  uint64  `json:"sequence" msgpack:"sequence"`
}

func sampleBenchPayload() benchPayload {
	return benchPayload{
		EventID:   "evt-2026-12-29-0001",
		Symbol:    "BTC/USDT",
		Exchange:  "binance",
		Timestamp: 1798502400123456789,
		Price:     98420.50,
		Quantity:  1.25,
		Side:      "buy",
		Sequence:  424242,
	}
}

// -----------------------------------------------------------------------------

func BenchmarkJSONSerializer_Marshal(b *testing.B) {
	s := NewJSONSerializer()
	payload := sampleBenchPayload()
	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		if _, err := s.Marshal(payload); err != nil {
			b.Fatalf("json marshal failed: %v", err)
		}
	}
}

// -----------------------------------------------------------------------------

func BenchmarkJSONSerializer_Unmarshal(b *testing.B) {
	s := NewJSONSerializer()
	raw, err := s.Marshal(sampleBenchPayload())
	if err != nil {
		b.Fatalf("json marshal setup failed: %v", err)
	}
	var dst benchPayload
	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		if uErr := s.Unmarshal(raw, &dst); uErr != nil {
			b.Fatalf("json unmarshal failed: %v", uErr)
		}
	}
}

// -----------------------------------------------------------------------------

func BenchmarkBinSerializer_Marshal(b *testing.B) {
	s := NewBinSerializer()
	payload := sampleBenchPayload()
	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		if _, err := s.Marshal(payload); err != nil {
			b.Fatalf("msgpack marshal failed: %v", err)
		}
	}
}

// -----------------------------------------------------------------------------

func BenchmarkBinSerializer_Unmarshal(b *testing.B) {
	s := NewBinSerializer()
	raw, err := s.Marshal(sampleBenchPayload())
	if err != nil {
		b.Fatalf("msgpack marshal setup failed: %v", err)
	}
	var dst benchPayload
	b.ReportAllocs()
	b.ResetTimer()
	for i := 0; i < b.N; i++ {
		if uErr := s.Unmarshal(raw, &dst); uErr != nil {
			b.Fatalf("msgpack unmarshal failed: %v", uErr)
		}
	}
}
