package main

import (
	"testing"
	"time"
)

func TestPickDelay(t *testing.T) {
	ms := time.Millisecond
	if got := pickDelay(900*ms, []time.Duration{120 * ms, 95 * ms}); got != 95*ms {
		t.Fatalf("min of follow-ups: %v", got)
	}
	if got := pickDelay(900*ms, []time.Duration{130 * ms}); got != 130*ms {
		t.Fatalf("one follow-up: %v", got)
	}
	if got := pickDelay(900*ms, nil); got != 900*ms {
		t.Fatalf("warm-up fallback: %v", got)
	}
}
