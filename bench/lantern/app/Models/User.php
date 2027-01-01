<?php

namespace App\Models;

use App\Enums\AccountRole;
use Illuminate\Database\Eloquent\Relations\HasMany;
use Illuminate\Foundation\Auth\User as Authenticatable;
use Laravel\Sanctum\HasApiTokens;

class User extends Authenticatable
{
    use HasApiTokens;

    protected $guarded = [];

    protected $hidden = ['password'];

    protected function casts(): array
    {
        return ['role' => AccountRole::class, 'password' => 'hashed'];
    }

    public function holds(): HasMany
    {
        return $this->hasMany(Hold::class);
    }

    public function copies(): HasMany
    {
        return $this->hasMany(CopyJob::class);
    }

    public function invitations(): HasMany
    {
        return $this->hasMany(Invitation::class);
    }

    public function isCourier(): bool
    {
        return $this->role === AccountRole::Courier;
    }
}
