import unittest

from live_web.recent_pages import LoadedPage, RecentPages


def loaded(text: str, at: float) -> LoadedPage:
    return LoadedPage("https://a.test/final", "T", text, "article", at)


class RecentPagesTests(unittest.TestCase):
    def setUp(self) -> None:
        self.now = 100.0
        self.pages = RecentPages(lambda: self.now, keep_seconds=120, capacity=3)

    def test_a_page_is_found_under_both_urls_until_it_expires(self) -> None:
        page = loaded("body", self.now)
        self.pages.put("w", ("https://a.test/", "https://a.test/final"), page)
        self.now += 119
        self.assertIs(page, self.pages.get("w", "https://a.test/"))
        self.assertIs(page, self.pages.get("w", "https://a.test/final"))
        self.now += 1
        self.assertIsNone(self.pages.get("w", "https://a.test/"))

    def test_sessions_never_see_each_others_pages(self) -> None:
        self.pages.put("w", ("https://a.test/",), loaded("body", self.now))
        self.assertIsNone(self.pages.get("other", "https://a.test/"))

    def test_forget_drops_only_that_sessions_pages(self) -> None:
        self.pages.put("w", ("https://a.test/",), loaded("mine", self.now))
        self.pages.put("other", ("https://a.test/",), loaded("theirs", self.now))
        self.pages.forget("w")
        self.assertIsNone(self.pages.get("w", "https://a.test/"))
        self.assertIsNotNone(self.pages.get("other", "https://a.test/"))

    def test_the_oldest_page_leaves_first_beyond_capacity(self) -> None:
        for index in range(4):
            self.pages.put("w", (f"https://a.test/{index}",), loaded("b", self.now))
        self.assertIsNone(self.pages.get("w", "https://a.test/0"))
        self.assertIsNotNone(self.pages.get("w", "https://a.test/3"))


if __name__ == "__main__":
    unittest.main()
