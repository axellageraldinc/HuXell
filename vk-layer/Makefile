CC ?= gcc
CFLAGS ?= -O2 -Wall -Wextra -fPIC -std=c11
LDFLAGS = -shared -pthread

TARGET = libhuxell_vk_x86_64.so

all: $(TARGET)

$(TARGET): huxell_vk.c
	$(CC) $(CFLAGS) $(LDFLAGS) -o $@ $<

clean:
	rm -f $(TARGET)

.PHONY: all clean
