<?php
// written by genco: the change-password plugin's driver that changes the
// password of the logged-in mailbox in genco, which checks the old one

class ChangePasswordgencoDriver
{
	const
		NAME        = 'genco',
		DESCRIPTION = 'Changes the mailbox password in genco';

	private string $sUrl;
	private string $sToken;

	function __construct(\RainLoop\Config\Plugin $oConfig, $oLogger)
	{
		$this->sUrl = $oConfig->Get('plugin', 'genco_url', '');
		$this->sToken = $oConfig->Get('plugin', 'genco_token', '');
	}

	public static function isSupported() : bool
	{
		return true;
	}

	public static function configMapping() : array
	{
		return [
			\RainLoop\Plugins\Property::NewInstance('genco_url')
				->SetLabel('genco URL'),
			\RainLoop\Plugins\Property::NewInstance('genco_token')
				->SetLabel('genco key')
				->SetType(\RainLoop\Enumerations\PluginPropertyType::PASSWORD),
		];
	}

	public function ChangePassword(
		\RainLoop\Model\Account $oAccount,
		\SnappyMail\SensitiveString $oPrevPassword,
		\SnappyMail\SensitiveString $oNewPassword
	) : bool
	{
		if (!$this->sUrl || !$this->sToken) {
			return false;
		}
		$sBody = \json_encode([
			'address' => $oAccount->Email(),
			'oldPassword' => $oPrevPassword->getValue(),
			'newPassword' => $oNewPassword->getValue(),
		]);
		$oContext = \stream_context_create(['http' => [
			'method' => 'POST',
			'header' => "Content-Type: application/json\r\n"
				. "Authorization: Bearer {$this->sToken}\r\n",
			'content' => $sBody,
			'timeout' => 60,
			'ignore_errors' => true,
		]]);
		$sResponse = @\file_get_contents($this->sUrl, false, $oContext);
		$sStatus = $http_response_header[0] ?? '';
		if (!\preg_match('#^HTTP/\S+ 200#', $sStatus)) {
			throw new \Exception("genco answered {$sStatus}: {$sResponse}");
		}
		return true;
	}
}
