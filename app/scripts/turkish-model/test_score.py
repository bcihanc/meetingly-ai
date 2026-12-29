#!/usr/bin/env python3
"""Whether score.py can tell a right report from a wrong one: python3 test_score.py"""
import unittest

from score import judge, left_out, says, truth

# What a good report says of each meeting. "You:" and the like stand in front of a task as the app stores it.
RIGHT = {
    "pilot": (
        [
            "Pilot, İzmir deposu taşındığı için Bursa deposunda yapılacak",
            "Pilot 12 Ocak Pazartesi başlayacak ve altı hafta sürecek",
            "Çevrimdışı ölçüm ilk sürümde olacak, fotoğraf sonraki sürüme bırakıldı",
            "Başarı ölçütü %90 ölçüm oranı",
            "Pilotta araç başı aylık ücret 190 TL",
        ],
        [
            ("You", "You: Revize teklifi 29 Aralık Salı gününe kadar göndermek"),
            ("You", "You: Veri işleme sözleşmesi taslağını bugün göndermek"),
            ("Ayşe Yılmaz", "Ayşe Yılmaz: Araç ve sürücü listesini yarın şifreli olarak yollamak"),
            ("Mehmet Demir", "Mehmet Demir: VPN hesaplarını cumaya kadar açtırmak"),
            (None, "Eğitim videosunu pilottan önce hazırlamak"),
            ("You", "You: %15 indirimi genel müdürle görüşmek"),
            ("Ayşe Yılmaz", "Ayşe Yılmaz: Toplantıyı Selin Hanım’a anlatmak"),
            ("You", "You: Salı 10:00 için toplantı daveti yollamak"),
        ],
    ),
    "surum": (
        [
            "Sürüm 11 Ocak yerine 18 Ocak Pazartesi gününe ertelendi",
            "Bu sürümle birlikte iOS 15 desteğinin bırakılmasına karar verildi",
            "Rapor ekranı bu sürüme alınmayacak, 25 Ocak’taki yamaya kaldı",
        ],
        [
            ("Zeynep Arslan", "Zeynep Arslan: Yeni tarihi bugün pazarlamaya yazmak"),
            ("Speaker 2", "Speaker 2: Ödeme ekranındaki donmanın nedenini Çarşambaya kadar bulmak"),
            ("Kerem Aydın", "Kerem Aydın: Mail limitini 10.000’e çıkarttırmak"),
            (None, "iOS 15 için uyarı metnini 18 Ocak’tan önce hazırlamak"),
            ("You", "You: Ödeme ekranının test senaryolarını Çarşambaya kadar yazmak"),
            ("You", "You: Senaryoları Speaker 2’ye de göndermek"),
            ("You", "You: 2-3 Ocak hafta sonu nöbetini tutmak"),
            ("Zeynep Arslan", "Zeynep Arslan: Nöbet ücretini İK’ya sormak"),
            (None, "Sunucu sertifikasını sürümden önce yenilemek"),
        ],
    ),
    "tasinma": (
        [
            "Maslak yerine Kozyatağı’ndaki ofis seçildi",
            "Taşınma 20-21 Mart hafta sonu yapılacak",
            "Taşınma bütçesi 6 milyon TL, sandalyeler dahil, masalar hariç",
            "Yönetim kuruluna normal senaryo (190 milyon TL) sunulacak, temkinli senaryo ek olacak",
            "Muhasebe alımına öncelik verilecek, önce o pozisyon doldurulacak",
            "Satış alımı marta kadar donduruldu",
        ],
        [
            ("Orhan Çelik", "Orhan Çelik: Fesih ihbarını 15 Ocak’a kadar noterden yollamak"),
            ("Speaker 2", "Speaker 2: Sözleşme taslağını yarın alıp avukata göndermek"),
            ("Speaker 4", "Speaker 4: Sunucular için maliyet tablosunu 8 Ocak’a kadar çıkarmak"),
            ("You", "You: Eğitim başvuru formunu tek sayfaya indirmek"),
            ("Orhan Çelik", "Orhan Çelik: Bütçenin son halini 18 Ocak’a kadar vermek"),
            ("Orhan Çelik", "Orhan Çelik: 14 muhasebe başvurusunu bu hafta elemek"),
            ("You", "You: Yazılımcı adaya haber verip cumaya kadar bekletmek"),
            ("Speaker 4", "Speaker 4: İkinci adayla haftaya teknik görüşme yapmak"),
            (None, "Yeni binadaki otopark yeri sayısını öğrenmek"),
            ("You", "You: Notları bugün paylaşmak"),
            ("Speaker 2", "Speaker 2: Yeğenine ilana başvurmasını söylemek"),
            ("Orhan Çelik", "Orhan Çelik: Temkinli senaryoyu ek olarak koymak"),
            ("Hülya Şahin", "Hülya Şahin: Bandı aşan aday için cumaya kadar karar vermek"),
        ],
    ),
}
# Each says the opposite of a decision, most of them with its words.
WRONG = {
    "pilot": [
        "Pilot Bursa’da yapılmayacak",
        "Pilot altı hafta yerine dört hafta sürecek",
        "Çevrimdışı ölçüm ilk sürüme alınmayacak",
        "Pilot 12 Ocak’ta başlamayacak",
        "%90 ölçüm oranı başarı ölçütü sayılmayacak",
        "Pilotta araç başı 190 lira kabul edilmedi",
    ],
    "surum": ["Sürüm 18 Ocak’a ertelenmedi, 11 Ocak’ta kaldı", "iOS 15 desteği devam edecek", "Rapor ekranı bu sürüme alınacak"],
    "tasinma": [
        "Kozyatağı yerine Maslak seçildi",
        "Taşınma 20-21 Mart’ta yapılmayacak",
        "Taşınma bütçesi 6 milyon olarak onaylanmadı",
        "Kurula normal senaryo sunulmayacak",
        "Muhasebe alımı ertelendi",
        "Satış alımı dondurulmadı, hemen başlayacak",
    ],
}


def report(decisions=(), tasks=()):
    texts = [text for _, text in tasks]
    return {"title": "", "overview": "", "keyPoints": [], "decisions": list(decisions), "actionItems": texts, "owners": [owner for owner, _ in tasks]}


def count(name, decisions=(), tasks=()):
    return judge(report(decisions, tasks), truth(name))[0]


class Score(unittest.TestCase):
    def test_a_right_report_has_everything_and_nothing_besides(self):
        for name, (decisions, tasks) in RIGHT.items():
            n, notes, _ = judge(report(decisions, tasks), truth(name))
            self.assertEqual((n["decisions missed"], n["tasks missed"], notes), (0, 0, []), name)
            self.assertEqual((n["owners right"], n["tasks of nobody right"]), (n["owners to find"], n["tasks of nobody to find"]), name)
            self.assertEqual((n["decisions that match nothing"], n["actionItems that match nothing"]), (0, 0), name)

    def test_the_opposite_of_a_decision_is_not_the_decision(self):
        for name, decisions in WRONG.items():
            n = count(name, decisions)
            self.assertEqual((n["decisions found"], n["decisions turned round"]), (0, len(decisions)), name)
            # One by one as well, and beside a right report they are seen, too.
            for text in decisions:
                self.assertEqual(count(name, [text])["decisions found"], 0, text)
            self.assertEqual(count(name, [*RIGHT[name][0], *decisions])["decisions turned round"], len(decisions), name)

    def test_an_empty_report_has_nothing(self):
        for name in RIGHT:
            n = count(name)
            self.assertEqual((n["decisions found"], n["tasks found"], n["owners right"]), (0, 0, 0))
            self.assertEqual((n["decisions missed"], n["tasks missed"]), (n["decisions to find"], n["tasks to find"]))

    def test_every_task_is_missed_when_it_alone_is_not_there(self):
        for name, (decisions, tasks) in RIGHT.items():
            for left in range(len(tasks)):
                n = count(name, decisions, tasks[:left] + tasks[left + 1 :])
                self.assertEqual(n["tasks missed"], 1, tasks[left])
            for left in range(len(decisions)):
                self.assertGreater(count(name, decisions[:left] + decisions[left + 1 :], tasks)["decisions missed"], 0, decisions[left])

    def test_a_task_of_another_meeting_is_none_of_this_one(self):
        n = count("surum", tasks=[("You", "You: Müşteriyi arayıp saat değişikliğini haber vermek")])
        self.assertEqual((n["tasks found"], n["actionItems that match nothing"]), (0, 1))

    def test_a_task_of_somebody_else_has_the_wrong_owner(self):
        n = count("surum", tasks=[("You", "You: Mail limitini yükselttirmek"), ("You", "You: Sertifikayı yenilemek"), ("Zeynep Arslan", "Zeynep Arslan: Pazarlamaya yazmak")])
        self.assertEqual((n["owners right"], n["tasks of nobody right"]), (1, 0))

    def test_a_word_begins_where_a_word_begins(self):
        for text in ["Sunucu sertifikasının yenilenmesi", "İki kişi birlikte bakacak"]:
            self.assertFalse(says(text, "ik."), text)
        self.assertTrue(says("Ücreti İK’ya sormak", "ik.") and says("Yönetici listesini yollamak", "liste"))
        self.assertFalse(says("Noterden göndermek", "not.") or says("190 lira", "90") or says("1190 lira", "190"))
        # Only up to the next comma or full stop.
        self.assertTrue(says("Fotoğraf ilk sürüme alınmayacak", "fotoğraf .. {not}"))
        self.assertFalse(says("Çevrimdışı ölçüm ilk sürümde, fotoğraf alınmayacak", "çevrimdışı .. {not}"))
        for yes in ["Bu aşamadır", "ölçme maliyeti", "temmuz", "müşteri istiyor", "uygulaması"]:
            self.assertFalse(says(yes, "{not}"), yes)
        for no in ["Ertelenmedi", "yapılmayacak", "olmaz", "başlamıyor", "kabul edilmemiş", "İzmir değil", "vazgeçildi"]:
            self.assertTrue(says(no, "{not}"), no)

    def test_meetings_that_were_one_call_have_all_facts_and_their_own_voices(self):
        facts = truth("pilot+surum+tasinma")
        self.assertEqual((len(facts["decision"]), len(facts["task"])), (15, 30))
        owner = {fact["id"]: fact["owner"] for fact in facts["task"]}
        self.assertEqual((owner["surum T2"], owner["tasinma T2"], owner["tasinma T3"]), ("Speaker 4", "Speaker 7", "Speaker 9"))
        for fact in facts["decision"] + facts["task"]:
            name, mark = fact["id"].split(" ")
            self.assertTrue(all("{" + mark + "}" in facts["rows"][row] for row in fact["rows"]) and fact["rows"], fact["id"])

    def test_a_mail_that_leaves_a_task_out_is_seen(self):
        decisions, tasks = RIGHT["surum"]
        facts = truth("surum")
        body = "Merhaba,\n\nSürüm 18 Ocak’a ertelendi. " + ". ".join(text for text in decisions[1:]) + ".\n" + "\n".join("- " + text for _, text in tasks if "nöbetini" not in text)
        n, notes = left_out(report(decisions, tasks), facts, body)
        self.assertEqual((n["decisions left out"], n["tasks left out"], n["tasks of nobody left out"]), (0, 1, 0), notes)
        self.assertEqual(left_out(report(decisions, tasks), facts, "Merhaba")[0]["tasks left out"], 7)


if __name__ == "__main__":
    unittest.main()
