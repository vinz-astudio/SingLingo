import ctypes
import os
import threading


class WinMCIAudioPlayer:
    """Native Windows MP3 audio player using built-in winmm.dll MCI (zero browser/external deps)."""

    def __init__(self, alias="songenglish_audio"):
        self._winmm = ctypes.windll.winmm
        self._alias = alias
        self._lock = threading.Lock()
        self._loaded = False
        self._playing = False
        self._length_ms = 0
        self._volume = 80

    def _mci(self, cmd):
        buf = ctypes.create_unicode_buffer(256)
        err = self._winmm.mciSendStringW(cmd, buf, 255, 0)
        return err, buf.value

    def load(self, file_path):
        abs_path = os.path.abspath(file_path)
        if not os.path.exists(abs_path):
            raise FileNotFoundError(f"Audio not found: {abs_path}")

        with self._lock:
            if self._loaded:
                self._mci(f"close {self._alias}")
                self._loaded = False
                self._playing = False

            err, _ = self._mci(f'open "{abs_path}" type mpegvideo alias {self._alias}')
            if err != 0:
                raise RuntimeError(f"MCI open failed with code {err}")

            self._mci(f"set {self._alias} time format milliseconds")
            self._mci(f"setaudio {self._alias} volume to {self._volume * 10}")
            _, len_str = self._mci(f"status {self._alias} length")
            self._length_ms = int(len_str) if len_str.isdigit() else 0
            self._loaded = True
            self._playing = False
            return self._length_ms

    def play(self, from_ms=None):
        with self._lock:
            if not self._loaded:
                return
            if from_ms is not None:
                self._mci(f"play {self._alias} from {max(0, int(from_ms))}")
            else:
                self._mci(f"play {self._alias}")
            self._playing = True

    def pause(self):
        with self._lock:
            if not self._loaded:
                return
            self._mci(f"pause {self._alias}")
            self._playing = False

    def resume(self):
        with self._lock:
            if not self._loaded:
                return
            self._mci(f"resume {self._alias}")
            self._playing = True

    def seek_ms(self, pos_ms):
        with self._lock:
            if not self._loaded:
                return
            pos_ms = max(0, min(int(pos_ms), self._length_ms or int(pos_ms)))
            if self._playing:
                self._mci(f"play {self._alias} from {pos_ms}")
            else:
                self._mci(f"seek {self._alias} to {pos_ms}")

    def set_speed(self, rate):
        """Set playback speed (e.g., 0.75 -> 750, 1.0 -> 1000, 1.25 -> 1250)."""
        with self._lock:
            if not self._loaded:
                return False
            err, _ = self._mci(f"set {self._alias} speed {int(rate * 1000)}")
            return err == 0

    def set_volume(self, percent):
        """Set playback volume (0 to 100 -> MCI 0 to 1000)."""
        with self._lock:
            self._volume = max(0, min(100, int(percent)))
            if not self._loaded:
                return False
            err, _ = self._mci(f"setaudio {self._alias} volume to {self._volume * 10}")
            return err == 0

    def get_position_ms(self):
        with self._lock:
            if not self._loaded:
                return 0
            err, val = self._mci(f"status {self._alias} position")
            if err == 0 and val.isdigit():
                return int(val)
            return 0

    def get_length_ms(self):
        return self._length_ms

    def get_mode(self):
        with self._lock:
            if not self._loaded:
                return "stopped"
            err, val = self._mci(f"status {self._alias} mode")
            return val.lower() if err == 0 else "stopped"

    def close(self):
        with self._lock:
            if self._loaded:
                self._mci(f"close {self._alias}")
                self._loaded = False
                self._playing = False


if __name__ == "__main__":
    p = WinMCIAudioPlayer()
    length = p.load("media/Hozier_Take_Me_to_Church.mp3")
    print("Loaded length (ms):", length)
    p.seek_ms(15000)
    print("Position after seek:", p.get_position_ms())
    print("Speed 0.75 ok:", p.set_speed(0.75))
    p.close()
    print("Closed cleanly.")
