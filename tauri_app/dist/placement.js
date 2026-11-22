// Original reading exercises. Bands indicate intended difficulty for SingLingo practice.
const placementBands = ["A1", "A2", "B1", "B2", "C1", "C2"];
const placementLength = 12;
const placementBank = [
  [
    ["Mia is hungry. She wants a sandwich.", "What does “hungry” mean here?", ["She wants food.", "She wants a drink.", "She wants to sleep."], 0],
    ["I walk to school with my sister.", "Who walks to school with me?", ["My teacher.", "My sister.", "My friend."], 1],
    ["The café opens at nine. Ben arrives at eight, so he waits outside.", "Why does Ben wait outside?", ["He is waiting for a friend.", "He has finished his coffee.", "The café is still closed."], 2],
    ["I lost my keys, but I found them under the table.", "What does “found” mean here?", ["I got my keys back.", "I put my keys away.", "I bought new keys."], 0],
    ["Sam has two cats and no dogs.", "Which animals does Sam have?", ["Two dogs.", "A cat and a dog.", "Two cats."], 2],
    ["Anna reads at home on Mondays. Today is Tuesday, and she goes swimming after school.", "What does Anna do today?", ["She reads at home.", "She goes swimming.", "She stays at school."], 1],
  ],
  [
    ["Lea borrowed a book from Dan and returned it the next day.", "What does “borrowed” mean here?", ["She bought it from Dan.", "She took it to use for a short time.", "She gave Dan a book to keep."], 1],
    ["You can leave your umbrella here until the rain stops.", "How long can the umbrella stay here?", ["Only before it starts raining.", "Only after the rain has stopped.", "Up to the time it stops raining."], 2],
    ["The bus normally stops outside the library. Today that road is closed, so it stops next to the market.", "Where should you wait for the bus today?", ["Near the market.", "Outside the library.", "On the closed road."], 0],
    ["I missed the train because I woke up late.", "What does “missed” mean here?", ["I got off early.", "I did not catch it.", "I forgot where it stops."], 1],
    ["Rosa has lived here since May.", "When did Rosa start living here?", ["In May.", "Before May.", "After May."], 0],
    ["Omar bought two concert tickets. His friend is sick, so Omar asks his sister to go with him instead.", "Why does Omar invite his sister?", ["The concert was her idea.", "She already has a ticket.", "His friend cannot come."], 2],
  ],
  [
    ["Despite the delay, the team managed to finish the work by Friday.", "What does “managed to” tell us?", ["They chose to delay it again.", "They were put in charge of it.", "They succeeded in doing it."], 2],
    ["If I had more time, I would cook every evening.", "What does the speaker suggest?", ["They currently have less time than they would like.", "They have already decided never to cook at home.", "They have enough time to cook each evening."], 0],
    ["The shop used to throw away bread at closing time. Now it gives the bread to a food bank, which collects it each evening.", "What has changed?", ["The shop closes earlier.", "The leftover bread is collected for others to use.", "The food bank buys fresh bread each morning."], 1],
    ["Leo turned down the extra shift so he could study.", "What did Leo do about the shift?", ["He swapped it with a colleague.", "He worked it for fewer hours.", "He refused it."], 2],
    ["You needn’t bring any food unless you have a special diet.", "What is the speaker telling most people?", ["They are expected to bring their own food.", "They can come without bringing food.", "They will be asked about their diet."], 1],
    ["A family booked a morning ferry to avoid traffic. Strong winds cancelled that ferry, so they drove to a different port and took an afternoon boat.", "How did their plans change?", ["They sailed later from another port.", "They waited at the first port until the wind dropped.", "They made the whole trip by car."], 0],
  ],
  [
    ["The new schedule is provisional and may change after staff give feedback.", "What does “provisional” mean here?", ["Set for now and open to change.", "Delayed until every member of staff approves.", "Official and final."], 0],
    ["Had it not been for Noor’s reminder, I would have missed the deadline.", "What does the speaker imply?", ["Noor was reminded about a deadline she missed.", "Noor’s reminder helped the speaker meet the deadline.", "The speaker met the deadline before Noor could remind them."], 1],
    ["The library extended its hours to help students who work during the day. Evening visits rose, but morning visits fell by roughly the same amount.", "Which conclusion does this support?", ["The total number of visits increased sharply.", "Students stopped visiting after work.", "Visits shifted toward the evening without a clear rise in the total."], 2],
    ["Once the rain eased, the match resumed after a forty-minute break.", "What does “resumed” describe?", ["The match started again.", "The match was called off.", "The match was moved to a new venue."], 0],
    ["The course would have attracted more applicants had it offered evening classes.", "What does the speaker imply about the actual course?", ["Most applicants took the evening classes.", "More people applied after evening classes began.", "It lacked evening classes, which may have limited interest."], 2],
    ["The town offered subsidies for electric bikes. Many residents applied, but most had already planned to buy one before the subsidy was announced.", "What does this suggest about the subsidy?", ["Most applicants changed their choice of transport because of it.", "The number of applications may overstate how many purchases it prompted.", "It attracted fewer applicants than the town expected."], 1],
  ],
  [
    ["The director was equivocal about the proposal, praising its aims without saying whether she would support it.", "What does “equivocal” describe?", ["A polite but definite refusal.", "A decision to support the proposal privately.", "An answer that leaves her position unclear."], 2],
    ["That the pilot scheme drew few complaints is hardly evidence that it worked; many of the people it was meant to serve never used it.", "What is the writer challenging?", ["The inference that few complaints imply success.", "The claim that the scheme was meant to serve a particular group.", "The suggestion that some users had no complaints."], 0],
    ["After the museum stopped charging for entry, attendance rose. It also opened a widely publicized exhibition that month. The board credits the ticket policy for the rise.", "What weakens the board’s conclusion?", ["Attendance might have been measured before either change.", "The exhibition could account for some of the increase.", "The board assumed the exhibition had no publicity."], 1],
    ["The committee endorsed the report with reservations about how the data had been collected.", "What did the committee express?", ["Doubt that any report existed.", "A rejection of the report’s recommendations.", "Support with a concern about the method."], 2],
    ["Only once the funding was withdrawn did the organisers acknowledge how heavily the festival relied on volunteers.", "What does the sentence imply?", ["The reliance became an issue the organisers openly recognised after the loss of funding.", "The volunteers withdrew because the organisers discussed the funding.", "The festival had avoided relying on volunteers before the funding was withdrawn."], 0],
    ["Remote workers in one survey reported higher job satisfaction. They also had greater control over their schedules, including when they worked on site. The researchers caution against attributing the difference solely to location.", "What distinction matters to the researchers?", ["Reported satisfaction can be useful only when schedules are fixed.", "Where people work and how much control they have may each affect satisfaction.", "Workers with flexible schedules cannot accurately report their satisfaction."], 1],
  ],
  [
    ["His apology was so heavily qualified that it amounted to a tacit defence of the decision.", "What does “tacit defence” mean here?", ["Support conveyed indirectly.", "An explicit justification.", "An unexpected admission of fault."], 0],
    ["The reviewer calls the argument elegant, which is generous if elegance consists in quietly assuming what one sets out to prove.", "What is the reviewer suggesting?", ["The argument proves a result more general than it claims.", "The apparent elegance conceals circular reasoning.", "The argument’s main flaw is its overly formal language."], 1],
    ["The archive was praised for giving ordinary residents a voice. Yet future historians may hear mainly those with the time and confidence to write down their stories, and mistake their accounts for the town’s collective memory.", "What assumption does the author question?", ["That people with time and confidence contributed to the archive.", "That the accounts reflect the experiences of the people who wrote them.", "That preserved accounts represent the community as a whole."], 2],
    ["The inquiry’s findings were couched in such anodyne terms that a reader could easily miss how serious the failures were.", "What does “anodyne” convey here?", ["Unusually technical and precise.", "Deliberately blunt and accusatory.", "So mild as to soften the force of the criticism."], 2],
    ["The concession was less a change of heart than a recognition that the original policy could no longer be enforced.", "Why did the person concede?", ["The policy had become impractical to enforce.", "Their convictions had shifted after a debate.", "They intended to enforce the policy more strictly."], 0],
    ["The foundation funds projects judged most likely to succeed. It then cites their success as proof that its intervention was essential. The report contains no comparison with projects that were similarly promising before funding decisions were made.", "What is the main weakness in the foundation’s reasoning?", ["It assumes promising projects always seek funding.", "It cannot separate the effect of its funding from projects’ pre-existing advantages.", "It treats statistical uncertainty as proof that its projects failed."], 1],
  ],
];

class PlacementCheck {
  constructor(random = Math.random) {
    this.random = random;
    this.answers = [];
    this.band = placementBands.indexOf("B1");
    this.remaining = placementBank.map((items) => [...items]);
    this.streak = [];
    this.question = this.nextQuestion();
  }

  nextQuestion() {
    if (this.answers.length === placementLength) return null;
    const nearest = this.remaining.reduce((best, items, band) =>
      items.length && (best === -1 || Math.abs(band - this.band) < Math.abs(best - this.band))
        ? band : best, -1);
    if (nearest !== this.band) this.streak = [];
    this.band = nearest;
    const items = this.remaining[nearest];
    // Rotate vocabulary, sentence meaning and passage comprehension as the band changes.
    const type = this.answers.length % 3;
    const preferred = items.filter((item) => placementBank[nearest].indexOf(item) % 3 === type);
    const pool = preferred.length ? preferred : items;
    const item = pool[Math.floor(this.random() * pool.length)];
    const [passage, prompt, choices, correct] = items.splice(items.indexOf(item), 1)[0];
    const options = choices.map((label, index) => ({ label, correct: index === correct }));
    for (let i = options.length - 1; i > 0; i--) {
      const j = Math.floor(this.random() * (i + 1));
      [options[i], options[j]] = [options[j], options[i]];
    }
    return { passage, prompt, options };
  }

  answer(choice) {
    if (!this.question) return;
    const correct = choice?.correct === true;
    this.answers.push({ band: this.band, attempted: Boolean(choice), correct });
    this.streak.push(correct);
    if (this.streak.length === 2) {
      const [first, second] = this.streak;
      if (first === second) {
        this.band = Math.max(0, Math.min(placementBands.length - 1, this.band + (first ? 1 : -1)));
      }
      this.streak = [];
    }
    this.question = this.nextQuestion();
  }

  result() {
    if (this.question) return null;
    const bands = placementBands.map(() => ({ total: 0, attempted: 0, correct: 0 }));
    for (const answer of this.answers) {
      const band = bands[answer.band];
      band.total++;
      band.attempted += Number(answer.attempted);
      band.correct += Number(answer.correct);
    }
    const attempted = this.answers.filter((answer) => answer.attempted).length;
    const correct = this.answers.filter((answer) => answer.correct).length;
    let rank = -1;
    if (attempted >= 6) {
      // Two correct answers with at least two-thirds accuracy support a practice band.
      // Repeated misses at a lower band cap the estimate.
      const ceiling = bands.findIndex((band) => band.total >= 2 && band.correct === 0);
      bands.forEach((band, index) => {
        if ((ceiling === -1 || index < ceiling) && band.correct >= 2 && band.correct * 3 >= band.total * 2) {
          rank = index;
        }
      });
      if (rank === -1 && bands[0].attempted >= 2) rank = 0;
    }
    const next = bands[rank + 1];
    const near = rank >= 0 && next?.total >= 2 && next.correct * 2 >= next.total
      ? placementBands[rank + 1] : null;
    return { level: placementBands[rank] || null, near, attempted, correct };
  }
}
