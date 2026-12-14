"""Serving/benchmark failure checks without starting a real model."""
import io
import pathlib
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import serve


class CudaGuard(unittest.TestCase):
    def test_memory_belongs_to_the_requested_process(self):
        result = subprocess.CompletedProcess([], 0, "11, 4096\n22, 8192\n", "")
        with mock.patch.object(serve.subprocess, "run", return_value=result):
            self.assertEqual(serve.cuda_memory(22), 8192)
            self.assertIsNone(serve.cuda_memory(33))

    def test_unavailable_telemetry_is_not_a_measurement(self):
        for code, output in [(0, "[N/A], [N/A]\n"), (0, "22, [N/A]\n"), (1, "22, 8192\n")]:
            with self.subTest(code=code, output=output), mock.patch.object(
                serve.subprocess, "run", return_value=subprocess.CompletedProcess([], code, output, "")
            ):
                self.assertIsNone(serve.cuda_memory(22))

    def test_healthy_http_cpu_fallback_is_stopped_and_rejected(self):
        process = mock.Mock(pid=22)
        process.poll.return_value = None
        with tempfile.TemporaryDirectory() as directory, \
                mock.patch.object(serve, "CACHE", pathlib.Path(directory)), \
                mock.patch.object(serve, "files_of", return_value=[]), \
                mock.patch.object(serve, "llama_command", return_value=["fake-server"]), \
                mock.patch.object(serve.subprocess, "Popen", return_value=process), \
                mock.patch.object(serve, "health", return_value=True), \
                mock.patch.object(serve, "cuda_memory", return_value=None), \
                mock.patch.object(serve, "stop") as stop:
            with self.assertRaisesRegex(SystemExit, "refusing CPU fallback"):
                serve.start({"name": "fixture", "engine": "llama.cpp"}, 18120, 1, 8192, [], require_cuda=True)
            self.assertEqual(stop.call_count, 2)

    def test_missing_or_unresponsive_driver_tool_is_not_a_measurement(self):
        for error in [FileNotFoundError(), subprocess.TimeoutExpired("nvidia-smi", 5)]:
            with self.subTest(error=error), mock.patch.object(serve.subprocess, "run", side_effect=error):
                self.assertIsNone(serve.cuda_memory(22))


class Benchmark(unittest.TestCase):
    def test_short_streams_finish_before_long_history_is_loaded(self):
        calls = []

        def stream(port, name, tokens):
            calls.append(tokens)
            return {"tokens": tokens, "decode_tps": 10, "ttft": .1, "wall": 1}

        def long(port, name):
            self.assertEqual(calls, [32, 64, 64, 64])
            return {"prompt_tokens": 16000}

        with mock.patch.object(serve, "stream_once", side_effect=stream), \
                mock.patch.object(serve, "long_context", side_effect=long):
            result = serve.bench(18120, "fixture", 64, (1, 2))
        self.assertEqual(result["protocol"], "short-before-long-v2")
        self.assertEqual(len(result["concurrency_2"]["streams"]), 2)

    def test_failed_concurrent_stream_cannot_be_silently_omitted(self):
        def stream(port, name, tokens):
            if tokens != 32:
                raise RuntimeError("worker failed")
            return {"tokens": tokens, "decode_tps": 10, "ttft": .1}

        with mock.patch.object(serve, "stream_once", side_effect=stream), \
                mock.patch.object(serve, "long_context") as long:
            with self.assertRaisesRegex(RuntimeError, "worker failed"):
                serve.bench(18120, "fixture", 64, (2,))
            long.assert_not_called()

    def test_stream_errors_and_empty_replies_are_not_throughput(self):
        for body, error in [(b'data: {"error":{"message":"context full"}}\n\n', "context full"),
                            (b'data: [DONE]\n\n', "no generated tokens")]:
            with self.subTest(body=body), mock.patch.object(
                    serve.urllib.request, "urlopen", return_value=io.BytesIO(body)):
                with self.assertRaisesRegex(RuntimeError, error):
                    serve.stream_once(18120, "fixture", 64)


if __name__ == "__main__":
    unittest.main()
