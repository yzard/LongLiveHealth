import unittest

from ocr_eval import score


class ScorerTests(unittest.TestCase):
    def test_deletion_wrong_unit_swapped_date_and_duplicate(self):
        labels = [
            dict(raw_name='A', raw_unit='mg/L', sampled_at='2026-08-01'),
            dict(raw_name='B', raw_unit='g/L', sampled_at=None),
            dict(raw_name='C', raw_unit='g/L', sampled_at='2026-08-02'),
        ]
        actual = [dict(labels[0], raw_unit='g/L', sampled_at=None), dict(labels[1], sampled_at='2026-08-01')]
        result = score(labels, {'observations': [*actual, actual[0]]})
        self.assertEqual((result['matched'], result['missing'], result['extra']), (2, 1, 1))
        self.assertEqual(result['fields']['raw_unit'], {'correct': 1, 'total': 3})
        self.assertEqual(result['fields']['sampled_at']['correct'], 0)
        self.assertEqual(result['fabricated_fields'], {'sampled_at': 1})

    def test_repeated_labels_match_once_each(self):
        first = dict(raw_name='A', raw_result='1')
        second = dict(raw_name='A', raw_result='2')
        result = score([first, second], {'observations': [first, second]})
        self.assertEqual(result['fields']['raw_result'], {'correct': 2, 'total': 2})


if __name__ == '__main__':
    unittest.main()
