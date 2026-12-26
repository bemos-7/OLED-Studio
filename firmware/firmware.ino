#include <ESP8266WiFi.h>
#include <Adafruit_SSD1306.h>

#include "config.h"
constexpr uint16_t port = 8006;

Adafruit_SSD1306 display(128, 64, &Wire, -1, 400000UL, 400000UL);
WiFiClient linkToStudio;

// Two complete frames can wait for the display while TCP receives the next one.
struct Packet {
  uint8_t fps;
  uint8_t restart;
  uint8_t pixels[1024];
};
static_assert(sizeof(Packet) == 1026, "Unexpected frame size");
Packet queue[2];
uint8_t head = 0;
uint8_t queued = 0;
size_t received = 0;
uint32_t dueUs = 0;
uint32_t lastData = 0;
uint32_t retryAt = 0;

void present(const Packet& frame) {
  // Convert the editor's horizontal MSB-first rows to SSD1306 vertical pages.
  uint8_t* output = display.getBuffer();
  for (int page = 0; page < 8; ++page) {
    for (int x = 0; x < 128; ++x) {
      uint8_t bits = 0;
      for (int row = 0; row < 8; ++row) {
        uint8_t b = frame.pixels[(8 * page + row) * 16 + x / 8];
        if (b & (0x80 >> (x % 8))) bits |= 1 << row;
      }
      output[page * 128 + x] = bits;
    }
  }
  display.display();
}

void setup() {
  Serial.begin(115200);
  if (!display.begin(SSD1306_SWITCHCAPVCC, 0x3C)) {
    Serial.println("SSD1306 init failed");
    for (;;) delay(1000);
  }
  display.clearDisplay();
  display.display();
  Wire.beginTransmission(0x3C);
  Serial.println(Wire.endTransmission() == 0 ? "OLED: I2C OK" : "OLED: no response at 0x3C");
  display.setTextSize(1);
  display.setTextColor(SSD1306_WHITE);
  display.setCursor(0, 0);
  display.println("OLED Studio");
  display.println("Connecting Wi-Fi...");
  display.display();
  WiFi.mode(WIFI_STA);
  WiFi.begin(ssid, password);
}

void loop() {
  yield();
  uint32_t now = millis();
  if (queued && int32_t(micros() - dueUs) >= 0) {
    const Packet& frame = queue[head];
    uint32_t interval = 1000000UL / frame.fps;
    uint32_t start = micros();
    present(frame);
    if (frame.restart) Serial.println("OLED: first frame displayed");
    // Never issue a burst of overdue frames after a network stall.
    if (frame.restart || int32_t(start - dueUs) > int32_t(interval)) dueUs = start;
    dueUs += interval;
    head ^= 1;
    --queued;
  }

  if (WiFi.status() != WL_CONNECTED) {
    if (linkToStudio.connected()) linkToStudio.stop();
    static uint32_t reportAt = 0;
    if (int32_t(now - reportAt) >= 0) {
      Serial.printf("Wi-Fi status: %d\n", int(WiFi.status()));
      reportAt = now + 5000;
    }
    delay(10);
    return;
  }
  if (!linkToStudio.connected()) {
    if (int32_t(now - retryAt) < 0) return;
    retryAt = now + 2000;
    linkToStudio.stop();
    if (!linkToStudio.connect(studio, port)) {
      Serial.println("Waiting for Studio on TCP 8006");
      return;
    }
    Serial.print("Studio connected at ");
    Serial.println(WiFi.localIP());
    linkToStudio.setNoDelay(true);
    linkToStudio.print("OLED1");
    received = queued = head = 0;
    lastData = millis();
    return;
  }
  if (now - lastData > 6000) {
    linkToStudio.stop();
    return;
  }
  if (queued == 2 || !linkToStudio.available()) return;
  uint8_t slot = (head + queued) % 2;
  Packet& next = queue[slot];
  int n = linkToStudio.read(reinterpret_cast<uint8_t*>(&next) + received, sizeof(Packet) - received);
  if (n <= 0) return;
  lastData = millis();
  received += n;
  if (received != sizeof(Packet)) return;
  if (next.fps < 1 || next.fps > 24 || next.restart > 1) {
    linkToStudio.stop();
    return;
  }
  if (next.restart) {
    head = slot;
    queued = 0;
    dueUs = micros();
  }
  ++queued;
  received = 0;
  linkToStudio.write(uint8_t(1));
}
