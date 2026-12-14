"""A failed coordinate probe must retain evidence and honor the chosen mode."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import grounding


class Grounding(unittest.TestCase):
    def test_empty_answer_records_response_and_selected_thinking_mode(self):
        response = {"choices": [{"message": {"content": "", "reasoning_content": "thinking"},
                                 "finish_reason": "length"}], "usage": {"completion_tokens": 4096}}
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "response.json"
            argv = ["grounding.py", "fixture", "--param", 'chat_template_kwargs={"enable_thinking":false}',
                    "--response-out", str(output)]
            with mock.patch.object(sys, "argv", argv), mock.patch.object(grounding, "Client") as client:
                client.return_value.chat.return_value = response
                with self.assertRaisesRegex(SystemExit, "no coordinates"):
                    grounding.main()
                self.assertEqual(client.return_value.chat.call_args.kwargs["chat_template_kwargs"],
                                 {"enable_thinking": False})
            self.assertEqual(json.loads(output.read_text())["response"], response)


if __name__ == "__main__":
    unittest.main()
