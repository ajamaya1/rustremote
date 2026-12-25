package main

import (
	"context"
	"os"
	"syscall"
	"testing"
	"time"
)

func contextFor(d time.Duration) (context.Context, context.CancelFunc) {
	return context.WithTimeout(context.Background(), d)
}

func dup(t *testing.T, fd int, f *os.File) int {
	t.Helper()
	mine, err := syscall.Dup(fd)
	if err != nil {
		t.Fatal(err)
	}
	f.Close()
	return mine
}
