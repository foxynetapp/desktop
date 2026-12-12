package main

import "time"

// pickDelay is the real delay a probe reports: the fastest follow-up request on the warmed-up
// connection, or the warm-up itself (which includes engine boot, DNS and handshakes) when none finished
// before the deadline. An over-estimate ranks the server low, which is the safe direction.
func pickDelay(warm time.Duration, follow []time.Duration) time.Duration {
	if len(follow) == 0 {
		return warm
	}
	best := follow[0]
	for _, d := range follow[1:] {
		best = min(best, d)
	}
	return best
}
