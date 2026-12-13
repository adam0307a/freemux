# Proje modunda `CLAUDE.md` ve Claude belleği — tasarım

Tarih: 2026-12-13
Durum: onaylandı ve uygulandı.

## Amaç

Proje moduyla (`MemoryMode::ThreadAndProject`) yapılan bir çalıştırmada, hangi
backend seçilirse seçilsin, Claude Code'un bu proje hakkında bildiklerini de
vermek: projedeki `CLAUDE.md` ve Claude'un kendi yazdığı otomatik bellek. İkisi de
her çalıştırmada diskten yeniden okunur.

## Kapsam dışı

- Yeni bellek modu veya yeni ekran
- Claude klasörüne yazmak (freemux yalnız okur)
- CLI, MCP ve skill yolları (bellek bugün yalnız TUI'da ekleniyor)
- Kullanıcının genel `~/.claude/CLAUDE.md` dosyası
- `CLAUDE.local.md`, `.claude/CLAUDE.md`, alt klasörlerdeki `CLAUDE.md` dosyaları
- `CLAUDE.md` içindeki `@dosya` içe aktarmalarını açmak

## Davranış

| Bellek modu | Eklenenler |
|---|---|
| Off | hiçbir şey |
| Thread (varsayılan) | thread geçmişi |
| Proje | thread geçmişi, `.freemux/memory.md`, `CLAUDE.md`, Claude belleği |

Claude belleği isteğe bağlıdır: yalnız Proje modu seçiliyken eklenir.

Mod seçimi saklanır. Kullanıcı bir kez Proje'yi seçtiğinde sonraki açılışlarda
seçili gelir. Yalnız kullanıcının alanı elle değiştirmesi kaydedilir; oturum içe
aktarırken yapılan otomatik `Off` → `Thread` geçişi kaydedilmez. İzin seçimini
saklayan mevcut desen kullanılır (`restore_permission`).

## Kaynaklar

### Depo kökü

Çalışma klasöründen yukarı doğru `.git` aranır; `git` komutu çalıştırılmaz.

- `.git` bir klasörse, onu içeren klasör köktür.
- `.git` bir dosyaysa `gitdir:` yolu okunur. Orada `commondir` varsa bu bir
  worktree'dir ve kök ana depodur. Yoksa (ör. submodule) `.git` dosyasını içeren
  klasör köktür.
- `.git` bulunamazsa çalışma klasörü kök sayılır.

### `CLAUDE.md`

`<kök>/CLAUDE.md`. Worktree'de çalışılıyorsa o worktree'nin kendi kökündeki dosya
okunur; ana depo kökü yalnız bellek klasörünü bulmak için kullanılır.

### Claude belleği

Varsayılan klasör `~/.claude/projects/<proje>/memory/`. Claude `<proje>` değerini
git deposundan türetir ve worktree'ler aynı klasörü paylaşır.

`<proje>` adı: ana depo kökünün mutlak yolunda ASCII harf ve rakam dışındaki her
karakter `-` yapılır (`E:\agentmux` → `E--agentmux`). Bu kural resmi dokümanda
yazmıyor; bu makinedeki klasörlerden çıkarıldı.

`autoMemoryDirectory` ayarı klasörü değiştirir. freemux bu ayarı **yalnız
kullanıcı ayarlarından** (`~/.claude/settings.json`) okur. Proje ayarlarından
okunmaz: klonlanan bir depo bu yolla herhangi bir klasörü gösterip içeriğini dış
bir sağlayıcıya göndertebilir.

Klasörün yalnız üst düzeyindeki `*.md` dosyaları okunur.

## Sınırlar

Mevcut sınırlar (thread 48K, `.freemux/memory.md` 16K karakter) değişmez.

| Parça | Sınır | Taşarsa |
|---|---|---|
| `CLAUDE.md` | 16K karakter | kesilir, kesildiği yazılır |
| Claude belleği | toplam 16K karakter | aşağıdaki gibi |

Bellekte önce `MEMORY.md` alınır (Claude'un yaptığı gibi en fazla ilk 200 satır).
Kalan yer, değiştirilme zamanı en yeni nottan başlayarak doldurulur. Notlar
bölünmez: sığmayan not atlanır ve atlanan sayısı belirtilir.

## Tekrarı atlama

`claude` backend'i `claude -p` ile ve `--bare` olmadan çalıştırılıyor
(`src/backends/claude.rs`), dolayısıyla `CLAUDE.md` ile belleği kendisi yükler.

| Durum | `CLAUDE.md` | Claude belleği |
|---|---|---|
| Çalışabilecek tek backend `claude` | atlanır | atlanır |
| Aynısı, worktree açık | **eklenir** | atlanır |
| Yedek (fallback) listesinde başka backend var | eklenir | eklenir |
| Zincir (pipeline) çalıştırması | eklenir | eklenir |
| Diğer backend'ler | eklenir | eklenir |

- "Worktree açık", freemux'un worktree seçeneğidir. Bu durumda `CLAUDE.md`
  eklenir, çünkü commit edilmemiş bir `CLAUDE.md` yeni worktree'de bulunmaz.
- OpenCode `AGENTS.md` yoksa `CLAUDE.md`'yi kendisi de okur, ama bunu atlamıyoruz.
  Davranış sürüme ve ortam değişkenlerine göre değişiyor. İki kez görülmesi
  zararsız, hiç görülmemesi zararlı.
- `.freemux/memory.md` hiçbir zaman atlanmaz.

## Gizlilik ve güvenlik

- Claude belleğinde özel notlar olabilir. Özellik yalnız Proje modunda çalışır,
  varsayılan mod değişmez.
- Bütün içerik `redact_secrets` işleminden geçer.
- `CLAUDE.md` sembolik bağlantıysa, gerçek yolu depo kökünün içinde kalmalıdır.
  Bellek klasöründeki sembolik bağlantılar atlanır.
- Bellek satırı neyin eklendiğini gösterir.

## Arayüz

Bellek satırındaki etiket hangi kaynakların ekleneceğini söyler:

```text
thread +Chat only · 36.6 KB
proj +Claude memory · +Chat only · 37.4 KB
proj +notes +CLAUDE.md +Claude memory 6/9 · 2t · 30 KB
proj claude reads its own · 2t · 21 KB
```

İki mod aynı biçimde yazılır; proje modu yalnız başa kaynak ekler. Dar satırda
kesilen kısım sondaki boyut ve tur sayısı olur. Geniş terminalde form sütunu
büyür (46–72 sütun). `6/9`, dokuz nottan altısının sığdığı anlamına gelir.
Run'a basınca etkinlik günlüğüne neyin eklendiğini söyleyen bir satır yazılır
(`memory attached: Claude memory (2 files) · Chat only session`). Backend yalnız `claude`
olduğu için atlanan parçalar etikette ve boyut tahmininde yer almaz.

## Uygulama

- **Yeni `src/claude_context.rs`:** depo kökünü bulma, klasör adı, kaynakları
  okuma ve sınırlama. Claude klasörünün yolu parametre olarak verilir; modül
  testte gerçek `~/.claude` klasörünü görmez.
- **`src/memory.rs`:** `render_memory_markdown` iki yeni bölüm alır (`CLAUDE.md`,
  Claude belleği). Bellek bölümünün başında bunların eski kalmış olabilecek arka
  plan notları olduğu yazar. Thread boşken yalnız bu kaynaklar varsa da dosya
  üretilir.
- **`src/tui/app.rs`:** backend ve yedek listesi formdan, `resolve_run_request`
  ile ortak tek bir işlevle (`fallback_for`) belirlenir; bellek satırı ve
  çalıştırma aynı kararı kullanır. Mod seçimi kaydedilip geri yüklenir.
- **`src/tui/ui.rs`:** boyut tahmini her karede çağrılıyor. Kaynak taraması
  çalışma klasörüne göre yaklaşık 2 saniye önbellekte tutulur.
- **`README.md` ve `skills/freemux/SKILL.md`:** Proje modunun yeni kaynakları
  anlatılır.

Akış:

```text
Run
 → backend ve yedekler belirlenir
 → depo kökü bulunur
 → .freemux/memory.md, CLAUDE.md, Claude belleği okunur
 → anahtarlar silinir, sınırlar uygulanır, tekrarlar atlanır
 → thread geçmişiyle tek geçici .md yazılır (%TEMP%/freemux-memory/)
 → dosyanın yolu prompt'a eklenir, backend okur
```

## Hata durumları

Bu kaynaklar çalıştırmayı hiçbir zaman durdurmaz. Eksik klasör, okunamayan veya
UTF-8 olmayan dosya, bozuk `settings.json` sessizce atlanır. Etikette yalnız
gerçekten bulunanlar görünür.

## Test

Hepsi geçici klasörlerle yapılır.

- Klasör adı: Windows ve Unix yolları, ASCII dışı karakterler, noktalı klasörler
- Depo kökü: normal depo, worktree, submodule, git olmayan klasör
- `autoMemoryDirectory`: kullanıcı ayarı uygulanır, proje ayarı yok sayılır
- Sınırlar: `MEMORY.md` önceliği, yeniden eskiye sıra, sığmayan not sayısı
- Atlama tablosundaki her satır
- Anahtar silme ve sembolik bağlantı kuralları
- Proje modu dışında hiçbir Claude içeriğinin eklenmemesi
- Mod seçiminin saklanıp geri yüklenmesi; testlerin gerçek dosyalara yazmaması

## Bilinen riskler

- `redact_secrets` yalnız bilinen biçimleri tanır: önekli anahtarlar, PEM özel
  anahtar blokları ve bağlantı adresindeki parolalar
  (`src/sessions/redact.rs`). AWS gizli anahtarları, JWT'ler, düz `password=`
  değerleri ve iş notları olduğu gibi gider.
- Proje modunu bugün yalnız `.freemux/memory.md` için seçen biri, güncellemeden
  sonra Claude belleğini de göndermiş olur. Sürüm notunda belirtilir.
- Mod seçimi geneldir. Proje modu bir kez seçilince, sonra açılan başka depoların
  belleği de eklenir.
- Geçici dosya diskte kalır ve artık Claude notlarını da içerir.
- Klasör adı kuralı ileride değişirse bellek bulunamaz ve sessizce atlanır.
  Etikette `+claude` görünmemesinden anlaşılır.
- `CLAUDE_CONFIG_DIR` ile taşınmış kurulumlar ilk sürümde desteklenmez.
