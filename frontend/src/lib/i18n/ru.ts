import type { Messages } from './en.ts';

const pluralRules = new Intl.PluralRules('ru');

/** Picks the Russian plural form: 1 процесс, 2 процесса, 5 процессов. */
export function plural(count: number, one: string, few: string, many: string): string {
	const forms: Partial<Record<Intl.LDMLPluralRule, string>> = { one, few, many };
	return forms[pluralRules.select(count)] ?? many;
}

export const ru: Messages = {
	common: {
		cancel: 'Отмена',
		copy: 'Копировать',
		copied: 'Готово',
		copiedName: (name) => `Скопировано: ${name}`,
		copyName: (name) => `Копировать: ${name}`,
		show: 'Показать',
		hide: 'Скрыть',
		dismiss: 'Закрыть',
		clipboardFailed: 'Нет доступа к буферу обмена. Выделите текст и скопируйте вручную.',
		required: 'Обязательно',
		selfReported: 'Со слов клиента',
		localhost: 'Локально',
		instanceContext: (slug) => `Инстанс ${slug}`
	},
	errors: {
		unreachable: 'Не удалось связаться с сервером. Проверьте соединение и повторите.',
		requestFailed: 'Запрос не выполнен. Повторите.',
		generic: 'Что-то пошло не так. Повторите.',
		wrongCredentials: 'Неверное имя пользователя или пароль.',
		pageMissing: 'Такой страницы нет',
		pageFailed: 'Запрос не выполнен',
		errorLabel: (status) => `Ошибка ${status}`,
		goToInstances: 'К инстансам'
	},
	nav: {
		primary: 'Основная навигация',
		instances: 'Инстансы',
		clients: 'Клиенты',
		users: 'Пользователи',
		catalog: 'Каталог',
		config: 'Конфиг',
		settings: 'Настройки',
		signOut: 'Выйти'
	},
	status: {
		RUNNING: 'РАБОТАЕТ',
		READY: 'ГОТОВ',
		IDLE: 'ОЖИДАЕТ',
		STOPPED: 'ОСТАНОВЛЕН',
		'NEEDS ATTENTION': 'НУЖНО ВНИМАНИЕ',
		ERROR: 'ОШИБКА'
	},
	auth: {
		signIn: 'Войти',
		signingIn: 'Вход',
		createAccount: 'Создать аккаунт',
		creatingAccount: 'Создание аккаунта',
		username: 'Имя пользователя',
		password: 'Пароль',
		passwordHelp: 'Не меньше 8 символов.',
		inviteCode: 'Код приглашения',
		inviteHelp: 'Для регистрации на этом хабе нужно приглашение. Попросите код у оператора.',
		noAccount: 'Нет аккаунта?',
		createOne: 'Создать',
		haveInvite: 'Есть приглашение?',
		haveAccount: 'Уже есть аккаунт?',
		signupClosedTag: 'Регистрация закрыта',
		signupClosed: 'Оператор хаба отключил новые аккаунты. Попросите его создать аккаунт для вас.',
		backToSignIn: 'Назад ко входу',
		signInTitle: 'Вход - MCP Hub',
		signupTitle: 'Создание аккаунта - MCP Hub',
		setupTag: 'Первичная настройка',
		setupTitle: 'Создать аккаунт администратора',
		setupBody: 'Пользователей ещё нет. Первый аккаунт станет администратором.'
	},
	slug: {
		label: 'Слаг инстанса',
		help: 'Часть вашего URL подключения. Строчные латинские буквы, цифры и дефисы.',
		invalid: 'Используйте строчные латинские буквы, цифры и дефисы, в начале буква или цифра.'
	},
	instances: {
		title: 'Инстансы',
		crumb: 'инстансы',
		newInstance: 'Новый инстанс',
		emptyMark: '[ 0 инстансов ]',
		emptyTitle: 'Серверов пока нет',
		emptyBody:
			'Выберите сервер из каталога, задайте слаг и добавьте свои учётные данные. Вы получите личный URL, который можно вставить в Claude.'
	},
	newInstance: {
		crumb: 'новый',
		server: 'Сервер',
		create: 'Создать инстанс',
		creating: 'Создание инстанса',
		cancel: 'Отмена',
		emptyMark: '[ 0 серверов ]',
		emptyTitle: 'Каталог пуст',
		emptyBody:
			'Здесь запускаются только серверы из каталога оператора, а на этом хабе ни один не включён. Добавьте сервер в catalog.toml и перезапустите хаб.',
		variables: 'Переменные',
		noVariables: 'Нет'
	},
	custom: {
		option: 'свой сервер (задать самому)',
		warningTag: 'Запуск на хабе',
		warningLead: 'Всё, что вы здесь зададите, запускается на самом хабе без песочницы.',
		warningBody:
			'Устанавливайте только то, чему доверяете. Описание хранится незашифрованным: учётные данные указывайте в секретных переменных, а не в аргументах или заголовках.',
		definition: 'Описание сервера',
		runtime: 'Среда выполнения',
		mode: 'Режим',
		package: 'Пакет',
		packageHelp:
			'имя@точная-версия. Устанавливается при сохранении, установочные скрипты отключены.',
		binaryPath: 'Бинарный файл',
		binaryPathHelp: 'Абсолютный путь на хабе или имя для поиска в его PATH.',
		bin: 'Точка входа',
		binHelp: 'Нужна, только если в пакете их несколько.',
		binPython: 'Скрипт, который устанавливает пакет. Для Python обязателен.',
		args: 'Аргументы',
		argsHelp: 'По одному в строке, передаются как есть. Оболочка не используется.',
		portEnv: 'Переменная порта',
		path: 'Путь эндпоинта',
		headers: 'Заголовки запросов',
		headersHelp:
			'По одному в строке: Имя: значение. {VAR} заменяется этой переменной, которая не попадает в процесс.',
		variables: 'Переменные окружения',
		variablesHelp: 'Процесс получит только их. Значения задаются после создания инстанса.',
		newVariable: 'Новая переменная',
		varName: 'Имя',
		varType: 'Тип',
		varEnum: 'Допустимые значения через запятую',
		varDescription: 'Описание',
		varSecret: 'Секрет',
		varRequired: 'Обязательная',
		varConflicts: 'Конфликтует с',
		varConflictsHelp: 'Выбор другой переменной пометит обе как взаимоисключающие альтернативы.',
		addVariable: 'Добавить переменную',
		removeVariable: 'Удалить',
		save: 'Сохранить описание',
		saveTitle: 'Сохранить это описание?',
		saveDetail: 'Запущенные процессы остановятся, а изменившийся пакет установится заново.',
		saved: 'Описание сохранено'
	},
	remote: {
		option: 'удалённый сервер по URL',
		warningTag: 'Работает не на хабе',
		warningLead: 'Удалённый сервер видит все запросы, которые шлют ему ваши приложения.',
		warningBody:
			'Его ответы попадают к вашим агентам и могут попытаться их обмануть. Добавляйте только сервисы, которым доверяете.',
		url: 'URL сервера',
		urlHelp: 'MCP-адрес сервиса без параметров запроса. Изменить его потом нельзя.',
		checking: 'Проверяем, как этот сервер выполняет вход.',
		checkUnclear: 'Хабу не удалось определить способ входа. Выберите его сами.',
		loginLabel: 'Вход',
		loginUnset: 'Выберите',
		loginRequired: 'Выберите способ входа на этот сервер.',
		login: { oauth: 'вход через OAuth', token: 'токен доступа', none: 'без входа' },
		loginHelp: {
			oauth: 'Вы войдёте в сервис после создания инстанса.',
			token: 'Отправляется с каждым запросом. Создайте его в настройках самого сервиса.',
			none: 'Запросы отправляются без учётных данных.'
		},
		header: 'Заголовок',
		headerHelp:
			'В Authorization отправляется «Bearer» и токен, в любом другом заголовке только токен.',
		token: 'Токен доступа',
		tokenNotSaved: (reason) => `Инстанс создан без токена: ${reason}`,
		meta: (host) => `удалённый: ${host}`,
		kvType: 'Тип',
		typeRemote: 'удалённый',
		kvAddress: 'Адрес',
		panel: 'Вход в сервис',
		kvState: 'Состояние',
		kvService: 'Сервис входа',
		kvSince: 'Подключён',
		state: {
			not_connected: 'НЕ ПОДКЛЮЧЁН',
			connected: 'ПОДКЛЮЧЁН',
			reconnect_required: 'НУЖЕН ВХОД'
		},
		connectHelp:
			'Войдите в сервис один раз. Все подключённые здесь приложения будут использовать этот вход.',
		connectedHelp:
			'Переподключитесь, чтобы войти с другим аккаунтом или рабочим пространством. Текущий вход действует, пока новый не завершится успешно.',
		connect: 'Подключить',
		connecting: 'Подключение',
		reconnect: 'Переподключить',
		disconnect: 'Отключить',
		disconnectTitle: 'Отключиться от сервиса?',
		disconnectDetail:
			'Хаб забудет этот вход, а инстанс остановится. Чтобы закрыть сам доступ, удалите хаб и в настройках сервиса.',
		disconnectProfileDetail:
			'Хаб забудет вход этого профиля. Остальные подключённые профили продолжат работать. Чтобы закрыть сам доступ, удалите хаб и в настройках сервиса.',
		disconnected: 'Отключено',
		reconnectLead: 'Срок входа в сервис истёк.',
		reconnectBody: 'Переподключитесь, чтобы приложения снова могли использовать этот сервер.',
		result: {
			connected: 'Подключено. Запустите инстанс, если он остановлен.',
			denied: 'Вход отменён на стороне сервиса.',
			failed: 'Сервис не завершил вход. Повторите.',
			expired: 'Срок этой попытки входа истёк. Начните её заново на странице инстанса.'
		}
	},
	instance: {
		label: 'Инстанс',
		metaCatalog: (id) => `каталог: ${id}`,
		metaCustom: 'свой сервер',
		metaMode: (mode) => `режим: ${mode}`,
		metaRuntime: (runtime) => `среда: ${runtime}`,
		start: 'Запустить',
		starting: 'Запуск',
		restart: 'Перезапустить',
		restarting: 'Перезапуск',
		stop: 'Остановить',
		stopping: 'Остановка',
		needsAttention: 'Нужно внимание',
		serverRemovedLead: 'Этот сервер удалён из каталога.',
		serverRemovedBody: 'Он не запустится, пока оператор не вернёт его. Инстанс можно удалить.',
		serverDisabledLead: 'Оператор отключил этот сервер.',
		serverDisabledBody: 'Он не запустится, пока его снова не включат. Инстанс можно удалить.',
		customDisabledLead: 'Оператор отключил пользовательские серверы.',
		customDisabledBody:
			'Этот сервер не запустится, пока их снова не включат. Инстанс можно удалить.',
		customRemoteDisabledLead: 'Оператор отключил удалённые серверы по URL.',
		secretsResetLead: 'Ваши сохранённые секреты удалены.',
		secretsResetBody:
			'Оператор сбросил ваш пароль, а это стирает секреты. Задайте их заново и запустите инстанс.',
		missingLead: 'Не заданы обязательные значения.',
		missingBody: (names) => `Перед запуском задайте: ${names}.`,
		connection: 'Подключение',
		connectionUrl: 'URL подключения',
		settings: 'Настройки',
		saveSettings: 'Сохранить настройки',
		settingsSaved: 'Настройки сохранены',
		renameTitle: (slug) => `Переименовать в ${slug}?`,
		renameDetail:
			'URL подключения изменится, поэтому все подключённые приложения придётся добавить заново. Запущенные процессы остановятся.',
		rename: 'Переименовать инстанс',
		deleteHeading: 'Удаление инстанса',
		deleteBody: 'Удаляет сохранённые значения и URL подключения. Это нельзя отменить.',
		deleting: 'Удаление',
		deleteTitle: 'Удалить инстанс?',
		deleteDetail: 'Сохранённые значения будут удалены, а все приложения отключены.',
		deleted: (slug) => `${slug} удалён`,
		stopTitle: 'Остановить инстанс?',
		stopDetail: 'Подключённые приложения потеряют доступ, пока вы его снова не запустите.',
		stopAction: 'Остановить инстанс',
		restartTitle: 'Перезапустить инстанс?',
		restartDetail:
			'Подключённые приложения переподключатся сами, а незавершённая работа отменится.',
		restartAction: 'Перезапустить инстанс',
		restarted: (slug) => `${slug} перезапущен`,
		liveNote: (count) =>
			`${plural(count, 'Завершится', 'Завершатся', 'Завершатся')} ${count} ${plural(count, 'активный процесс', 'активных процесса', 'активных процессов')}. `,
		statusPanel: 'Статус',
		live: 'онлайн',
		kvStatus: 'Статус',
		kvMode: 'Режим',
		kvRuntime: 'Среда',
		kvPackage: 'Пакет',
		kvProcesses: 'Процессы',
		liveCount: (count) => `активно: ${count}`,
		kvLastExit: 'Выход',
		kvProfiles: 'Профили'
	},
	profiles: {
		heading: 'Профили',
		count: (current, max) => `${current} из ${max}`,
		singleHelp:
			'Используйте несколько аккаунтов этого сервиса за одним URL подключения. У каждого профиля свой вход или значения.',
		add: 'Добавить профиль',
		adding: 'Добавление',
		currentName: 'Имя текущего аккаунта',
		currentPlaceholder: 'Работа',
		newName: 'Имя нового аккаунта',
		newPlaceholder: 'Личный',
		labelHelp: 'От 1 до 40 символов, уникальное в пределах инстанса.',
		sameNames: 'Дайте профилям разные имена.',
		nameRequired: 'Введите имя профиля.',
		limitsTag: 'При 2+ профилях',
		limitsBody:
			'Доступны только инструменты (без ресурсов, промптов, elicitation и потоков от сервера). Подключённые клиенты получают доступ ко всем профилям инстанса, включая добавленные позже. Запущенные процессы остановятся, чтобы клиенты обновили список инструментов.',
		addedNote:
			'Подключённые клиенты также получат доступ к новому профилю. Запущенные процессы остановятся, чтобы клиенты обновили список инструментов.',
		rename: 'Переименовать',
		save: 'Сохранить',
		saving: 'Сохранение',
		remove: 'Удалить',
		removing: 'Удаление',
		removeTitle: (label) => `Удалить профиль ${label}?`,
		removeDetail:
			'Удалит сохранённые значения или вход в сервис для этого профиля и остановит запущенные процессы. Это нельзя отменить.',
		removeAction: 'Удалить профиль',
		added: (label) => `Профиль ${label} добавлен`,
		renamed: (label) => `Профиль переименован в ${label}`,
		removed: (label) => `Профиль ${label} удалён`,
		fallbackLabel: 'Если профиль не указан',
		fallbackAsk: 'Спрашивать (требовать hub_profile)',
		fallbackUse: (label) => `Использовать ${label}`,
		fallbackHelp:
			'Агенты выбирают профиль через аргумент hub_profile. Выберите профиль по умолчанию, чтобы сделать аргумент необязательным; изменение остановит запущенные процессы.',
		fallbackSaved: 'Настройка профиля по умолчанию сохранена',
		switcherLabel: 'Учётные данные профиля',
		missingValues: 'Не заданы значения'
	},
	env: {
		heading: 'Переменные окружения',
		headingRemote: 'Учётные данные',
		hint: 'секреты только для записи',
		required: 'Обязательные',
		optional: 'Необязательные',
		optionalCount: (set, total) => `задано ${set} из ${total}`,
		secretTag: 'Секрет',
		secretPlaceholder: 'Больше не будет показан',
		notSetOption: 'Не задано',
		replace: 'Заменить',
		remove: 'Удалить',
		stateSet: 'ЗАДАНО',
		stateNotSet: 'НЕ ЗАДАНО',
		stateUnused: 'НЕ ИСПОЛЬЗУЕТСЯ',
		setOn: (date) => `задано ${date}`,
		conflictsWith: (names) => `Конфликтует с ${names}. Сначала удалите это значение.`,
		alternativeTo: (names) => `Альтернатива ${names}: задайте что-то одно.`,
		save: 'Сохранить',
		saving: 'Сохранение',
		saved: (name) => `${name} сохранено`,
		savedRestart: (name) => `${name} сохранено. Перезапустите, чтобы применить.`,
		removed: (name) => `${name} удалено`,
		removeTitle: (name) => `Удалить ${name}?`,
		removeDetail: 'Значение будет удалено. Запущенные процессы хранят свою копию до перезапуска.',
		removeDetailRemote: 'Значение будет удалено и больше не отправится на сервер.',
		removeAction: 'Удалить переменную',
		restart: 'Перезапустить'
	},
	tools: {
		heading: 'Фильтр инструментов',
		enabledCount: (enabled, total) => `включено ${enabled} из ${total}`,
		empty:
			'Инструментов пока не видно. Они появятся, когда подключённое приложение запросит список.',
		help: 'Выключенные инструменты скрыты от приложений, а их вызовы отклоняются. Изменения применяются сразу.',
		search: 'Поиск инструментов',
		noMatch: 'Ничего не найдено.',
		on: 'ВКЛ',
		off: 'ВЫКЛ'
	},
	clients: {
		title: 'Подключённые клиенты',
		pageTitle: 'Клиенты - MCP Hub',
		emptyMark: '[ 0 клиентов ]',
		emptyTitle: 'Нет подключённых приложений',
		emptyBody:
			'Добавьте URL подключения инстанса в Claude или другое приложение. Оно появится здесь, когда вы одобрите доступ.',
		unnamed: 'Приложение без имени',
		client: 'Клиент',
		redirectHost: 'Хост перенаправления',
		instance: 'Инстанс',
		created: 'Создан',
		lastUsed: 'Использован',
		actions: 'Действия',
		never: 'Никогда',
		revoke: 'Отозвать',
		revoking: 'Отзыв',
		revokeTitle: (name) => `Отозвать доступ: ${name}?`,
		revokeDetail: (slug) =>
			`Клиент потеряет доступ к ${slug}. Запущенные процессы инстанса остановятся, а другие подключённые приложения переподключатся сами.`,
		revoked: (name) => `Доступ отозван: ${name}`
	},
	settings: {
		title: 'Настройки',
		pageTitle: 'Настройки - MCP Hub',
		account: 'Аккаунт',
		username: 'Имя',
		role: 'Роль',
		roleAdmin: 'Администратор',
		roleUser: 'Пользователь',
		password: 'Смена пароля',
		currentPassword: 'Текущий пароль',
		newPassword: 'Новый пароль',
		newPasswordHelp: 'Не меньше 8 символов. В других браузерах сессии завершатся.',
		savePassword: 'Сменить пароль',
		savingPassword: 'Смена пароля',
		passwordChanged: 'Пароль изменён',
		appearance: 'Оформление',
		theme: 'Тема',
		themeSystem: 'Системная',
		themeDark: 'Тёмная',
		themeLight: 'Светлая',
		themeHelp: 'Системная следует настройкам устройства. Выбор хранится в этом браузере.',
		language: 'Язык',
		languageHelp:
			'Хранится в этом браузере. Описания переменных и вывод серверов остаются без перевода.'
	},
	consent: {
		label: 'Разрешение доступа',
		pageTitle: 'Разрешение доступа - MCP Hub',
		failed: 'Сбой',
		expiredTitle: 'Срок запроса истёк',
		expiredBody: 'Начните подключение из приложения заново.',
		noInstanceTitle: (slug) => `У вас нет инстанса ${slug}`,
		noInstanceBody: 'Приложение запросило этот инстанс. Создайте его и проверьте снова.',
		createInstance: 'Создать инстанс',
		checkAgain: 'Проверить снова',
		client: 'Клиент',
		instance: 'Инстанс',
		unnamed: 'Приложение без имени',
		title: (client, slug) => `Разрешить ${client} использовать ваш инстанс ${slug}?`,
		loopbackLabel: '[ ! ] Перенаправление на ваш компьютер',
		loopbackHelp:
			'Доступ получит приложение на вашем компьютере. Разрешайте, только если вы сами только что начали этот вход с этого устройства.',
		redirectLabel: 'Вы вернётесь на',
		redirectHelp: 'Имя клиента указано им самим. Доверяйте хосту перенаправления, а не имени.',
		scope:
			'Оно сможет от вашего имени вызывать все включённые инструменты этого инстанса во всех его профилях, включая добавленные позже, пока вы не отзовёте доступ в разделе «Клиенты».',
		deny: 'Отклонить',
		denying: 'Отклонение',
		approve: 'Разрешить',
		approving: 'Разрешение',
		signedInAs: (username) => `Вы вошли как ${username}`
	},
	log: {
		heading: 'Вывод',
		hint: 'со скрытыми секретами',
		aria: 'Вывод сервера',
		empty: 'Вывода пока нет. Он появится, когда подключится приложение.'
	},
	guides: {
		summary: 'Подключить приложение',
		step: (client, step) => `${client}, шаг ${step}`,
		addServer: 'Добавьте сервер:',
		signIn: 'Войдите:',
		claudeCodeSignIn: 'Выполните /mcp в Claude Code, выберите сервер и войдите.',
		desktopName: 'Claude Desktop и claude.ai',
		desktopOpen: 'Откройте Customize > Connectors (в некоторых версиях Settings > Connectors).',
		desktopPaste: 'Выберите Add custom connector и вставьте URL подключения:',
		desktopConnect: 'Нажмите Connect и разрешите доступ на этом хабе.',
		desktopReachable:
			'Claude подключается из облака Anthropic, поэтому хаб должен быть доступен по публичному HTTPS.',
		addToFile: (file) => `Добавьте в ${file}:`,
		cursorSignIn: 'При первом подключении Cursor откроет браузер для входа.',
		vscodeSignIn: 'Запустите сервер из этого файла, и VS Code предложит войти.'
	},
	adminUsers: {
		title: 'Пользователи',
		pageTitle: 'Пользователи - MCP Hub',
		usersHeading: 'Аккаунты',
		user: 'Пользователь',
		role: 'Роль',
		status: 'Статус',
		instances: 'Инстансы',
		created: 'Создан',
		actions: 'Действия',
		tagAdmin: 'Админ',
		tagYou: 'Вы',
		statusActive: 'АКТИВЕН',
		statusDisabled: 'ОТКЛЮЧЁН',
		promote: 'Сделать админом',
		demote: 'Снять права',
		disable: 'Отключить',
		enable: 'Включить',
		resetPassword: 'Сбросить пароль',
		promoteTitle: (name) => `Сделать ${name} администратором?`,
		promoteDetail: 'Пользователь получит доступ к включённым разделам администрирования.',
		promoted: (name) => `${name} теперь администратор`,
		demoteTitle: (name) => `Снять права администратора с ${name}?`,
		demoteDetail:
			'Доступ к администрированию сразу пропадёт. Его пользовательские серверы остановятся, если они отключены глобально.',
		demoted: (name) => `${name} больше не администратор`,
		disableTitle: (name) => `Отключить ${name}?`,
		disableDetail:
			'Завершит все сессии пользователя, отзовёт подключённые приложения и остановит его серверы.',
		disabled: (name) => `${name} отключён`,
		enabled: (name) => `${name} включён`,
		resetTitle: (name) => `Сбросить пароль для ${name}?`,
		resetDetail:
			'Безвозвратно удалит все сохранённые переменные, отзовёт приложения и создаст новый пароль.',
		resetAction: 'Сбросить пароль',
		resetDoneTag: 'Новый пароль',
		resetDoneBody: (name) =>
			`Временный пароль для ${name}. Скопируйте его сейчас - он больше не будет показан.`,
		passwordCopyName: 'новый пароль',
		invitesHeading: 'Приглашения',
		inviteDays: 'Срок действия (дней)',
		inviteNote: 'Заметка',
		inviteNotePlaceholder: 'Необязательная пометка (например, для alice)',
		inviteAdmin: 'Приглашение админа',
		createInvite: 'Создать приглашение',
		creatingInvite: 'Создание приглашения',
		inviteCreatedTag: 'Приглашение создано',
		inviteCreatedBody: 'Передайте этот одноразовый код сейчас - он больше не будет показан.',
		inviteCopyName: 'код приглашения',
		inviteEmpty: 'Приглашений пока нет.',
		inviteColNote: 'Заметка',
		inviteColRole: 'Роль',
		inviteColStatus: 'Статус',
		inviteStatusUsed: (who, date) =>
			who ? `Использовано (${who}) ${date}` : `Использовано ${date}`,
		inviteStatusExpires: (date) => `До ${date}`,
		inviteStatusExpired: (date) => `Истекло ${date}`,
		revokeInvite: 'Отозвать',
		revokeInviteTitle: 'Отозвать приглашение?',
		revokeInviteDetail: 'Неиспользованный код приглашения сразу перестанет работать.',
		inviteRevoked: 'Приглашение отозвано'
	},
	adminConfig: {
		title: 'Конфиг',
		pageTitle: 'Конфиг - MCP Hub',
		readOnlyTag: 'Только чтение',
		readOnlyBody: (path) =>
			`Процесс хаба не может записывать в ${path}. Проверьте права монтирования контейнера.`,
		restartTag: 'Нужен перезапуск',
		restartBody:
			'Некоторые изменённые лимиты (размер тела запроса или одновременное хеширование паролей) применятся после перезапуска хаба.',
		restartFieldHelp: 'Применяется после перезапуска хаба.',
		save: 'Сохранить настройки',
		saving: 'Сохранение настроек',
		reset: 'Сбросить изменения',
		saved: 'Настройки сохранены',
		sectionServer: 'Сервер',
		signupMode: 'Режим регистрации',
		signupEnabled: 'Открыта (для всех)',
		signupInviteOnly: 'По приглашениям',
		signupDisabled: 'Отключена',
		sectionCatalog: 'Каталог',
		requireLock: 'Требовать catalog.lock',
		allowCustomServers: 'Разрешить локальные пользовательские серверы для всех',
		allowCustomRemotes: 'Разрешить удалённые серверы по URL для всех',
		customInstallTimeout: 'Таймаут установки (секунды)',
		sectionLimits: 'Лимиты процессов и запросов',
		maxProcessesPerUser: 'Макс. процессов на пользователя',
		maxSessionsPerInstance: 'Макс. сессий на инстанс',
		maxProcessesTotal: 'Макс. процессов всего',
		maxSpawnsPerMinute: 'Макс. запусков на пользователя / мин',
		maxPendingRequests: 'Макс. ожидающих запросов на сессию',
		maxInstancesPerUser: 'Макс. инстансов на пользователя',
		maxConcurrentHashes: 'Макс. одновременных хешей пароля',
		idleTimeout: 'Таймаут простоя (секунды)',
		initTimeout: 'Таймаут инициализации (секунды)',
		requestTimeout: 'Таймаут запроса (секунды)',
		upstreamStartTimeout: 'Таймаут запуска HTTP-сервера (секунды)',
		maxBodyBytes: 'Макс. размер тела запроса (байт)',
		maxLineBytes: 'Макс. длина строки stdio/SSE (байт)',
		outputTailBytes: 'Размер буфера вывода (байт)',
		sectionHttpMode: 'HTTP-режим',
		portRangeStart: 'Начало диапазона портов',
		portRangeEnd: 'Конец диапазона портов',
		sectionNetwork: 'Сеть',
		allowHttpUrls: 'Разрешить обычный HTTP в переменных',
		selfAddresses: 'Собственные адреса (по одному IP в строке)',
		trustedProxies: 'Доверенные прокси (по одному IP или CIDR в строке)',
		sectionRateLimits: 'Ограничения частоты (запросов в минуту)',
		rlLogin: 'Вход (на IP)',
		rlLoginUser: 'Вход (на логин)',
		rlSignup: 'Регистрация',
		rlPasswordChange: 'Смена пароля',
		rlOauthRegister: 'OAuth register',
		rlOauthAuthorize: 'OAuth authorize',
		rlOauthToken: 'OAuth token',
		rlOauthRevoke: 'OAuth revoke',
		rlRemoteConnect: 'Подключение и проверка удалённых серверов',
		sectionOAuth: 'OAuth и сессии',
		accessTokenTtl: 'TTL access-токена (секунды)',
		refreshTokenTtl: 'TTL refresh-токена (секунды)',
		authCodeTtl: 'TTL кода авторизации (секунды)',
		webSessionTtl: 'TTL веб-сессии (секунды)',
		sectionKdfAndAudit: 'KDF паролей и аудит',
		kdfMemory: 'Память Argon2 (КиБ)',
		kdfIterations: 'Итерации Argon2',
		kdfParallelism: 'Параллелизм Argon2',
		auditRetention: 'Хранение журнала аудита (дней)',
		sectionOperatorOnly: 'Настройки оператора (только чтение)',
		operatorOnlyHint: 'Меняется в settings.toml на хосте',
		adminPolicy: 'Права администраторов',
		pathsHeading: 'Пути',
		runtimesHeading: 'Среды выполнения',
		on: 'ВКЛ',
		off: 'ВЫКЛ'
	},
	adminCatalog: {
		title: 'Каталог',
		pageTitle: 'Каталог - MCP Hub',
		addServer: 'Добавить сервер',
		readOnlyTag: 'Только чтение',
		readOnlyBody: (path) =>
			`Процесс хаба не может записывать в ${path}. Проверьте права монтирования контейнера.`,
		emptyMark: '[ 0 серверов ]',
		emptyTitle: 'В каталоге нет серверов',
		emptyBody: 'Добавьте сервер, чтобы пользователи могли создавать его инстансы.',
		statusEnabled: 'ВКЛЮЧЁН',
		statusDisabled: 'ОТКЛЮЧЁН',
		lockedTag: 'ЗАФИКСИРОВАН',
		unlockedTag: 'БЕЗ LOCK',
		instancesCount: (count) => `${count} ${plural(count, 'инстанс', 'инстанса', 'инстансов')}`,
		edit: 'Изменить',
		reinstall: 'Переустановить',
		reinstalling: 'Переустановка',
		delete: 'Удалить',
		deleting: 'Удаление',
		newServerHeading: 'Новый сервер каталога',
		editServerHeading: (id) => `Редактирование ${id}`,
		serverId: 'ID сервера',
		serverIdHelp: 'Строчные латинские буквы, цифры и дефисы (1-32 символа). Позже изменить нельзя.',
		serverType: 'Тип сервера',
		typeLocal: 'Локальный (процесс на хабе)',
		typeRemote: 'Удалённый (внешний MCP URL)',
		remoteUrl: 'URL удалённого MCP',
		remoteUrlHelp: 'Полный http(s) URL удалённого MCP-эндпоинта.',
		remoteAuth: 'Аутентификация',
		remoteAuthNone: 'Без входа или токен в заголовке',
		remoteAuthOauth: 'OAuth 2.1 (вход каждого пользователя)',
		remoteHeaders: 'Заголовки запросов',
		remoteHeadersHelp: 'По одному в строке, как Name: value. {VAR} подставляется из переменной.',
		remoteVariablesHelp: 'Переменные, которые пользователи задают для шаблонов заголовков.',
		enabledLabel: 'Включён',
		enabledHelp: 'Отключённый сервер остаётся в catalog.toml, но не фиксируется и не запускается.',
		saveAndLock: 'Сохранить и зафиксировать',
		savingAndLocking: 'Фиксация и установка',
		saveRemote: 'Сохранить сервер',
		savingRemote: 'Сохранение сервера',
		saved: (id) => `Сервер ${id} сохранён и зафиксирован`,
		savedRemote: (id) => `Сервер ${id} сохранён`,
		reinstalled: (id) => `Сервер ${id} переустановлен`,
		reinstallTitle: (id) => `Переустановить ${id}?`,
		reinstallDetail: (count) =>
			count > 0
				? `Заново зафиксирует и установит пакет. Запущенные процессы (${count}) будут остановлены.`
				: 'Заново зафиксирует и установит пакет с нуля.',
		deleteTitle: (id) => `Удалить ${id}?`,
		deleteDetail: (count) =>
			count > 0
				? `Удалит сервер из catalog.toml и catalog.lock. Существующие инстансы (${count}) будут остановлены и помечены как удалённые.`
				: 'Удалит сервер из catalog.toml и catalog.lock.',
		deleted: (id) => `Сервер ${id} удалён`
	},
	apiErrors: [
		[/^admin access is required$/, () => 'Требуются права администратора.'],
		[/^initial setup is already complete$/, () => 'Первичная настройка уже завершена.'],
		[
			/^user management is disabled by the operator$/,
			() => 'Управление пользователями отключено оператором.'
		],
		[
			/^admin promotion is disabled by the operator$/,
			() => 'Назначение администраторов отключено оператором.'
		],
		[
			/^config editing is disabled by the operator$/,
			() => 'Редактирование конфига отключено оператором.'
		],
		[
			/^catalog editing is disabled by the operator$/,
			() => 'Редактирование каталога отключено оператором.'
		],
		[/^you cannot demote yourself$/, () => 'Нельзя снять права администратора с самого себя.'],
		[/^you cannot disable yourself$/, () => 'Нельзя отключить собственный аккаунт.'],
		[
			/^cannot demote the last active admin$/,
			() => 'Нельзя снять права с последнего активного администратора.'
		],
		[
			/^cannot disable the last active admin$/,
			() => 'Нельзя отключить последнего активного администратора.'
		],
		[
			/^use account settings to change your own password$/,
			() => 'Для смены собственного пароля используйте раздел настроек.'
		],
		[
			/^settings file is not writable; check mount permissions$/,
			() => 'Файл настроек недоступен для записи. Проверьте права монтирования.'
		],
		[
			/^catalog file is not writable; check mount permissions$/,
			() => 'Файл каталога недоступен для записи. Проверьте права монтирования.'
		],
		[
			/^catalog already has a server named (\S+)$/,
			(match) => `В каталоге уже есть сервер с ID ${match[1]}.`
		],
		[/^cannot reinstall a disabled server$/, () => 'Нельзя переустановить отключённый сервер.'],
		[
			/^remote servers do not need installation$/,
			() => 'Удалённым серверам не требуется установка.'
		],
		[/^invalid username or password$/, () => 'Неверное имя пользователя или пароль.'],
		[/^not logged in$/, () => 'Вы не вошли в аккаунт.'],
		[/^not found$/, () => 'Не найдено.'],
		[/^internal error$/, () => 'Внутренняя ошибка сервера.'],
		[/^too many attempts; try again later$/, () => 'Слишком много попыток. Повторите позже.'],
		[/^sign-up is disabled$/, () => 'Регистрация отключена.'],
		[/invite/i, () => 'Этот код приглашения недействителен.'],
		[/^username is taken$/, () => 'Это имя пользователя занято.'],
		[
			/^username must be 1-(\d+) letters, digits, or - _ \.$/,
			(match) => `Имя пользователя: от 1 до ${match[1]} латинских букв, цифр или символов - _ .`
		],
		[
			/^password must be at least (\d+) characters$/,
			(match) => `Пароль должен быть не короче ${match[1]} символов.`
		],
		[/^password is too long$/, () => 'Пароль слишком длинный.'],
		[/^the current password is wrong$/, () => 'Текущий пароль неверен.'],
		[/^you have no instance with this slug$/, () => 'У вас нет инстанса с таким слагом.'],
		[
			/^you already have an instance with this slug$/i,
			() => 'У вас уже есть инстанс с таким слагом.'
		],
		[/^this server was removed from the catalog$/, () => 'Этот сервер удалён из каталога.'],
		[/^the operator has turned this server off$/, () => 'Оператор отключил этот сервер.'],
		[
			/^slug must be lowercase letters/,
			() => 'Слаг: строчные латинские буквы, цифры и дефисы, в начале буква или цифра.'
		],
		[/^unknown server$/, () => 'Неизвестный сервер.'],
		[
			/^the operator has turned custom servers off$/,
			() => 'Оператор отключил пользовательские серверы.'
		],
		[
			/^only a custom instance has a definition to change$/,
			() => 'Описание можно менять только у своего сервера.'
		],
		[
			/^you can have at most (\d+) instances$/,
			(match) =>
				`Можно создать не больше ${match[1]} ${plural(Number(match[1]), 'инстанса', 'инстансов', 'инстансов')}.`
		],
		[
			/^this server doesn't allow that variable$/,
			() => 'Этот сервер не допускает такую переменную.'
		],
		[/^value is too long$/, () => 'Значение слишком длинное.'],
		[/^value contains a NUL byte$/, () => 'Значение содержит байт NUL.'],
		[
			/^(\S+) can't be set together with (\S+); remove that first$/,
			(match) => `${match[1]} нельзя задать вместе с ${match[2]}. Сначала удалите ${match[2]}.`
		],
		[/^set these values first: (.+)$/, (match) => `Сначала задайте: ${match[1]}.`],
		[/^(\S+) is required and can't be empty$/, (match) => `${match[1]} не может быть пустым.`],
		[/^(\S+) must be a number$/, (match) => `${match[1]} должно быть числом.`],
		[/^(\S+) must be true or false$/, (match) => `${match[1]} должно быть true или false.`],
		[/^(\S+) must be one of: (.+)$/, (match) => `${match[1]} должно быть одним из: ${match[2]}.`],
		[/^URLs must use https$/, () => 'URL должен использовать https.'],
		[/^the URL has no host$/, () => 'В URL нет хоста.'],
		[/^the URL's host could not be resolved$/, () => 'Не удалось определить адрес хоста из URL.'],
		[/^the URL points at an internal address$/, () => 'URL указывает на внутренний адрес.'],
		[
			/^this host is only allowed on ports 80 and 443$/,
			() => 'Этот хост разрешён только на портах 80 и 443.'
		],
		[/^connect this server first$/, () => 'Сначала подключите этот сервер.'],
		[
			/^this server has no login to connect$/,
			() => 'У этого сервера нет входа, который можно подключить.'
		],
		[
			/^the operator has turned remote servers by URL off$/,
			() => 'Оператор отключил удалённые серверы по URL.'
		],
		[
			/^a remote server's address can't be changed/,
			() => 'Адрес удалённого сервера изменить нельзя. Добавьте его заново.'
		],
		[
			/^header (\S+) can't be used with auth = "oauth"$/,
			(match) => `Заголовок ${match[1]} нельзя использовать вместе с OAuth.`
		],
		[/^the URL points at this hub$/, () => 'URL указывает на этот же хаб.'],
		[/^the URL is not valid$/, () => 'Некорректный URL.'],
		[/^the URL must start with https:\/\/$/, () => 'URL должен начинаться с https://.'],
		[
			/^the URL must not contain a username or password$/,
			() => 'В URL не должно быть имени пользователя или пароля.'
		],
		[/^the URL must not contain a fragment$/, () => 'В URL не должно быть фрагмента (#).'],
		[
			/^the URL must not contain a query string$/,
			() => 'В URL не должно быть параметров запроса (?).'
		],
		[/^the URL is too long$/, () => 'URL слишком длинный.'],
		[/^the headers are too long$/, () => 'Заголовки слишком длинные.'],
		[/^invalid header name (.*)$/, (match) => `Недопустимое имя заголовка: ${match[1]}.`],
		[
			/^header (\S+) is managed by the hub$/,
			(match) => `Заголовком ${match[1]} управляет сам хаб.`
		],
		[
			/^the server or its login service can't be reached$/,
			() => 'Не удалось связаться с сервером или его сервисом входа.'
		],
		[
			/^the server or its login service can't be used/,
			() => 'Адрес сервера или его сервиса входа запрещён на этом хабе.'
		],
		[
			/^this server doesn't offer a login the hub can use$/,
			() => 'Этот сервер не предлагает вход, который поддерживает хаб.'
		],
		[
			/doesn't support PKCE, which the hub requires$/,
			() => 'Сервис входа не поддерживает PKCE, а без него хаб не подключается.'
		],
		[
			/^this server doesn't let apps register themselves/,
			() => 'Этот сервер не позволяет приложениям регистрироваться. Используйте токен доступа.'
		],
		[/^the login service refused the hub$/, () => 'Сервис входа отказал хабу.'],
		[
			/^the login service doesn't accept this hub's address/,
			() => 'Сервис входа не принимает адрес этого хаба. Используйте токен доступа.'
		],
		[
			/^profile name must be between 1 and 40 characters$/,
			() => 'Имя профиля должно быть от 1 до 40 символов.'
		],
		[
			/^profile name must not contain control characters$/,
			() => 'Имя профиля не может содержать управляющие символы.'
		],
		[
			/^this instance already has a profile with that name$/,
			() => 'У этого инстанса уже есть профиль с таким именем.'
		],
		[
			/^an instance can have at most (\d+) profiles$/,
			(match) =>
				`У инстанса может быть не больше ${match[1]} ${plural(Number(match[1]), 'профиля', 'профилей', 'профилей')}.`
		],
		[/^you can't remove the last profile$/, () => 'Нельзя удалить последний профиль.'],
		[/^unknown profile$/, () => 'Неизвестный профиль.']
	]
};
